#!/usr/bin/env python3
"""The MQTT bridge against a real Mosquitto broker: TLS, logins, a broker that goes away.

`tower gateway --service` runs on its simulated dongle (no hardware) and connects to a Mosquitto
started here on free loopback ports; `mosquitto_sub` and `mosquitto_pub` play the clients. The CLI's
own tests cover the embedded broker; this covers what they cannot: another implementation of MQTT and
of TLS, and a broker that restarts with nothing kept.

    just mosquitto            build `tower` and run every check (about half a minute)
    just mosquitto --keep     leave the certificates and the logs behind, and say where

Needs `mosquitto` with its clients and `openssl` on PATH (`brew install mosquitto`, `apt install
mosquitto mosquitto-clients openssl`). On Ubuntu 26.04 AppArmor keeps Mosquitto from the files of this
test ("Unable to open config file"): `sudo apparmor_parser -R /etc/apparmor.d/mosquitto` lifts that
until the next boot. Exit status 1 when a check fails. Python >= 3.11, standard library only.
"""

from __future__ import annotations

import getpass
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any
from typing import Callable, Optional

REPO = Path(__file__).resolve().parent.parent
TARGET = Path(os.environ.get("CARGO_TARGET_DIR") or REPO / "target")
TOWER = TARGET / "debug" / ("tower.exe" if os.name == "nt" else "tower")
USER, PASSWORD = "ops", "not-a-secret"
#: The simulated network has one node of every application.
NODES = 6
#: Long enough for a loaded CI runner; a check ends as soon as it is met.
PATIENCE = 20.0


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def run(*cmd: object, **kw: Any) -> subprocess.CompletedProcess[str]:
    return subprocess.run([str(c) for c in cmd], capture_output=True, text=True, timeout=60, **kw)


def must(*cmd: object) -> None:
    done = run(*cmd)
    if done.returncode != 0:
        sys.exit(f"{cmd[0]} failed: {done.stderr.strip()}")


class Broker:
    """Mosquitto with two TLS listeners: one asks for a login, one also for a client certificate."""

    def __init__(self, tmp: Path) -> None:
        self.tmp = tmp
        self.login, self.mutual = free_port(), free_port()
        self.process: Optional[subprocess.Popen[bytes]] = None
        key = ("-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes")
        for ca in ("ca", "stranger"):
            must("openssl", "req", "-x509", *key, "-days", "2", "-subj", f"/CN=TOWER test {ca}",
                 "-keyout", tmp / f"{ca}.key", "-out", tmp / f"{ca}.pem")
        for name, use, extra in (
            ("server", "serverAuth", "subjectAltName=DNS:localhost\n"),
            ("client", "clientAuth", ""),
        ):
            must("openssl", "req", "-new", *key, "-subj", f"/CN={name}",
                 "-keyout", tmp / f"{name}.key", "-out", tmp / f"{name}.csr")
            (tmp / f"{name}.ext").write_text(f"extendedKeyUsage={use}\n{extra}")
            must("openssl", "x509", "-req", "-days", "2", "-in", tmp / f"{name}.csr", "-CA", tmp / "ca.pem",
                 "-CAkey", tmp / "ca.key", "-CAcreateserial", "-extfile", tmp / f"{name}.ext",
                 "-out", tmp / f"{name}.pem")
        must("openssl", "pkcs12", "-export", "-in", tmp / "client.pem", "-inkey", tmp / "client.key",
             "-out", tmp / "client.p12", "-passout", f"pass:{PASSWORD}")
        must("mosquitto_passwd", "-b", "-c", tmp / "logins", USER, PASSWORD)
        tls = f"cafile {tmp / 'ca.pem'}\ncertfile {tmp / 'server.pem'}\nkeyfile {tmp / 'server.key'}\n"
        (tmp / "mosquitto.conf").write_text(
            # Nothing is kept over a restart: whatever is retained afterwards the bridge sent again.
            # Started by root (a container), Mosquitto would become a user that cannot read these files.
            f"user {getpass.getuser()}\npersistence false\nallow_anonymous false\npassword_file {tmp / 'logins'}\n"
            f"listener {self.login} 127.0.0.1\n{tls}"
            f"listener {self.mutual} 127.0.0.1\n{tls}require_certificate true\n"
        )

    def start(self) -> None:
        with open(self.tmp / "mosquitto.log", "ab") as log:
            self.process = subprocess.Popen(
                ["mosquitto", "-c", str(self.tmp / "mosquitto.conf")], stdout=log, stderr=log
            )
        if not wait_for(self.listening):
            sys.exit("mosquitto did not start:\n" + (self.tmp / "mosquitto.log").read_text())

    def listening(self) -> bool:
        with socket.socket() as s:
            return s.connect_ex(("127.0.0.1", self.login)) == 0

    def stop(self) -> None:
        if self.process:
            self.process.terminate()
            self.process.wait(10)
            self.process = None

    def client(self, tool: str, *args: object) -> "subprocess.CompletedProcess[str]":
        return run(tool, "-h", "localhost", "-p", self.login, "--cafile", self.tmp / "ca.pem",
                   "-u", USER, "-P", PASSWORD, "-q", 1, *args)

    def retained(self, topics: str) -> dict[str, str]:
        """The retained messages under `topics`, by topic."""
        out = self.client("mosquitto_sub", "-t", topics, "--retained-only", "-W", 1, "-F", "%t %p").stdout
        return dict(line.partition(" ")[::2] for line in out.splitlines())

    def publish(self, topic: str, payload: str, *args: object) -> None:
        self.client("mosquitto_pub", "-t", topic, "-m", payload, *args)


def wait_for(condition: Callable[[], bool], patience: float = PATIENCE) -> bool:
    end = time.monotonic() + patience
    while not condition():
        if time.monotonic() >= end:
            return False
        time.sleep(0.1)
    return True


class Bridge:
    """`tower gateway --service` on the simulated dongle, its log in a file."""

    def __init__(self, broker: Broker, name: str, port: int, *args: object, password: str = PASSWORD,
                 host: str = "localhost") -> None:
        self.log_file = broker.tmp / f"{name}.log"
        with open(self.log_file, "wb") as log:
            self.process = subprocess.Popen(
                [str(TOWER), "gateway", "--service", "--simulate", "--mqtt", f"mqtts://{host}:{port}",
                 "--mqtt-user", USER, *map(str, args)],
                stdout=log, stderr=log,
                env={**os.environ, "TOWER_MQTT_PASSWORD": password,
                     "TOWER_MQTT_CLIENT_IDENTITY_PASSWORD": PASSWORD},
            )

    def log(self) -> str:
        return self.log_file.read_text(errors="replace")

    def end(self, how: int = signal.SIGTERM) -> None:
        self.process.send_signal(how)
        self.process.wait(10)


class Checks:
    def __init__(self) -> None:
        self.failed = 0

    def check(self, what: str, met: bool, evidence: object = "") -> None:
        print(f"{'PASS' if met else 'FAIL'}  {what}" + (f"\n      {evidence}" if not met else ""), flush=True)
        self.failed += not met


def main() -> int:
    for tool in ("mosquitto", "mosquitto_sub", "mosquitto_pub", "mosquitto_passwd", "openssl"):
        if shutil.which(tool) is None:
            sys.exit(f"{tool} is not on PATH (brew install mosquitto; apt install mosquitto mosquitto-clients)")
    subprocess.run(["cargo", "build", "--locked", "-p", "tower-cli"], cwd=REPO, check=True)
    tmp = Path(tempfile.mkdtemp(prefix="tower-mosquitto-"))
    broker, checks = Broker(tmp), Checks()
    bridges: list[Bridge] = []
    try:
        broker.start()
        session(broker, checks, bridges)
        refusals(broker, checks, bridges)
    finally:
        for bridge in bridges:
            if bridge.process.poll() is None:
                bridge.process.kill()
        broker.stop()
        if "--keep" in sys.argv or checks.failed:
            print(f"logs and certificates: {tmp}")
        else:
            shutil.rmtree(tmp)
    return 1 if checks.failed else 0


def session(broker: Broker, checks: Checks, bridges: list[Bridge]) -> None:
    """One bridge from its first connection to its end, over a restart of the broker."""
    ca = ("--mqtt-ca", broker.tmp / "ca.pem")
    bridge = Bridge(broker, "bridge", broker.login, *ca)
    bridges.append(bridge)

    def state() -> str:
        payload = broker.retained("tower/gateway/status").get("tower/gateway/status", "{}")
        return str(json.loads(payload).get("state"))

    def nodes() -> dict[str, str]:
        return broker.retained("tower/nodes/+")

    def actuator_node() -> str:
        """The simulated node with a relay and an LED: its topic, once its kind is known."""
        return next((t for t, p in nodes().items() if json.loads(p)["kind"] == "actuator"), "")

    online = wait_for(lambda: state() == "online" and len(nodes()) == NODES and actuator_node() != "")
    checks.check("connects over TLS with a login, and publishes its nodes", online, bridge.log())
    actuator = actuator_node()

    def led(on: bool) -> bool:
        value = json.dumps(on)
        broker.publish(f"{actuator}/set/led", value)
        topic = f"{actuator}/setting/led"
        return wait_for(lambda: json.loads(broker.retained(topic).get(topic, "{}")).get("value") is on, 5)

    checks.check("a value set by another client comes back as the node's state", led(True) and led(False))
    def cli(*args: str) -> "subprocess.CompletedProcess[str]":
        return run(TOWER, "nodes", "--mqtt", f"mqtts://localhost:{broker.login}", *ca, "--mqtt-user", USER,
                   *args, env={**os.environ, "TOWER_MQTT_PASSWORD": PASSWORD})

    listed = cli("list")
    checks.check("`tower nodes list` over the same broker", listed.returncode == 0 and "actuator" in listed.stdout,
                 listed.stdout + listed.stderr)
    # A broker of another make hands out what it retains, and the receipts, in its own order.
    node = actuator.rsplit("/", 1)[1]
    done = [cli("set", node, "led", "on"), cli("values", node, "led"), cli("set", node, "led", "off", "--no-wait")]
    told = "".join(r.stdout for r in done)
    sent = wait_for(lambda: cli("values", node, "led").stdout == "off\n", 5)
    checks.check("`tower nodes set` and `values`, with and without waiting for the node",
                 told.startswith("led on\non\nsent to ") and sent, told + "".join(r.stderr for r in done))

    broker.stop()
    time.sleep(2)  # some reports meet a closed port
    broker.start()
    back = wait_for(lambda: state() == "online" and len(nodes()) == NODES)
    checks.check("a restarted broker, which kept nothing, has everything again", back, bridge.log())
    checks.check("and the bridge listens on it", led(True) and led(False), bridge.log())

    if os.name != "nt":
        bridge.end(signal.SIGKILL)
        checks.check("a killed bridge leaves `offline` behind (its last will)",
                     wait_for(lambda: state() == "offline"), state())
        # A stored request would run again at every connect.
        broker.publish(f"{actuator}/set/led", "true", "-r")
        mutual = Bridge(broker, "mutual", broker.mutual, *ca,
                        "--mqtt-client-identity", broker.tmp / "client.p12")
        bridges.append(mutual)
        checks.check("connects where the broker asks for a client certificate",
                     wait_for(lambda: state() == "online"), mutual.log())
        checks.check("a retained request is refused, and cleared from the broker",
                     wait_for(lambda: not broker.retained(f"{actuator}/set/led"), 5)
                     and "ignoring a retained command" in mutual.log(), mutual.log())
        mutual.end()
        checks.check("a bridge that is stopped leaves `offline` behind",
                     wait_for(lambda: state() == "offline"), state())


def refusals(broker: Broker, checks: Checks, bridges: list[Bridge]) -> None:
    """What must not connect, each with the reason in the log. All at once: they only wait."""
    ca, stranger = broker.tmp / "ca.pem", broker.tmp / "stranger.pem"
    wrong = [
        ("a wrong password", "refuses the login",
         Bridge(broker, "password", broker.login, "--mqtt-ca", ca, password="wrong")),
        ("a certificate of another CA", "certificate",
         Bridge(broker, "stranger", broker.login, "--mqtt-ca", stranger)),
        ("a host name the certificate does not hold", "certificate|hostname",
         Bridge(broker, "hostname", broker.login, "--mqtt-ca", ca, host="127.0.0.1")),
        ("no client certificate where one is asked for", "certificate|alert|closed",
         Bridge(broker, "no-identity", broker.mutual, "--mqtt-ca", ca)),
    ]
    bridges.extend(bridge for _, _, bridge in wrong)
    for what, reason, bridge in wrong:
        told = wait_for(lambda: any(r in bridge.log().lower() for r in reason.split("|")), 8)
        checks.check(f"refused, and the log says why: {what}", told, bridge.log())
    status = broker.retained("tower/gateway/status").get("tower/gateway/status", "")
    checks.check("none of them got through", '"offline"' in status, status)


if __name__ == "__main__":
    sys.exit(main())
