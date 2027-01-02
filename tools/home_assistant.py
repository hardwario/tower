#!/usr/bin/env python3
"""The gateway's nodes in a real Home Assistant: found by themselves, and controlled from there.

`tower gateway --home-assistant` runs on its simulated dongle (no hardware) with its own broker, and Home
Assistant, the newest stable one in a container, is connected to that as a user would do it. The engine's
tests hold what the bridge says; this holds that Home Assistant takes it, which changes with its releases.

    just home-assistant           build `tower` and run every check (about half a minute)
    just home-assistant --keep    leave both running, and say where to look at them

Needs Docker Desktop or the like (`host.docker.internal` has to reach this computer's loopback); the first
run fetches the image, about 700 MB. Exit status 1 when a check fails. Python >= 3.11, standard library
only.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any, Callable

from mosquitto import REPO, TOWER, Checks, free_port, run, wait_for

IMAGE = "ghcr.io/home-assistant/home-assistant:stable"
NAME = "tower-home-assistant"
#: No account of anybody: it lives as long as the container.
USER, PASSWORD = "bench", "not-a-secret"
#: Home Assistant takes its time to start, and a node that sleeps to take a command.
START, WAKE = 180.0, 60.0


class HomeAssistant:
    """Home Assistant in its container, and its REST API."""

    def __init__(self, config: Path) -> None:
        self.base = f"http://127.0.0.1:{free_port()}"
        self.token = ""
        (config / "configuration.yaml").write_text("default_config:\nlogger:\n  default: warning\n")
        port = self.base.rsplit(":", 1)[1]
        done = run("docker", "run", "-d", "--rm", "--name", NAME, "-p", f"127.0.0.1:{port}:8123",
                   "-v", f"{config}:/config", IMAGE)
        if done.returncode != 0:
            sys.exit(f"docker run failed: {done.stderr.strip()}")

    def call(self, path: str, body: Any = None, form: bool = False) -> Any:
        data, head = None, {"Authorization": f"Bearer {self.token}"} if self.token else {}
        if body is not None:
            data = (urllib.parse.urlencode(body) if form else json.dumps(body)).encode()
            head["Content-Type"] = "application/x-www-form-urlencoded" if form else "application/json"
        request = urllib.request.Request(self.base + path, data, head)
        with urllib.request.urlopen(request, timeout=20) as answer:
            return json.load(answer)

    def is_up(self) -> bool:
        try:
            return bool(self.call("/api/onboarding"))
        except (OSError, ValueError):
            return False

    def connect(self, broker: int) -> None:
        """What a user does at the first start: an account, and the MQTT integration on our broker."""
        client = {"client_id": self.base + "/"}
        person = {"name": USER, "username": USER, "password": PASSWORD, "language": "en"}
        code = self.call("/api/onboarding/users", client | person)["auth_code"]
        grant = client | {"grant_type": "authorization_code", "code": code}
        self.token = self.call("/auth/token", grant, form=True)["access_token"]
        flow = self.call("/api/config/config_entries/flow", {"handler": "mqtt"})
        plain = {"set_client_cert": False, "set_ca_cert": "off"}
        answers = {"broker": "host.docker.internal", "port": broker, "other_settings": plain}
        self.call(f"/api/config/config_entries/flow/{flow['flow_id']}", answers)

    def states(self) -> dict[str, dict[str, Any]]:
        return {s["entity_id"]: s for s in self.call("/api/states")}

    def do(self, service: str, entity: str, **data: Any) -> None:
        self.call(f"/api/services/{service.replace('.', '/')}", {"entity_id": entity, **data})


class Gateway:
    """`tower gateway` on its simulated dongle, with a node of each kind."""

    def __init__(self, tmp: Path) -> None:
        self.port = free_port()
        self.log_file = tmp / "gateway.log"
        env = {**os.environ, "TOWER_DATA_DIR": str(tmp / "data")}
        with open(self.log_file, "ab") as log:
            self.process = subprocess.Popen(
                [str(TOWER), "gateway", "--service", "--simulate", "--home-assistant",
                 "--broker", f"127.0.0.1:{self.port}"],
                stdout=log, stderr=log, env=env)

    def nodes(self, *args: str) -> str:
        done = run(TOWER, "nodes", *args, "--mqtt", f"127.0.0.1:{self.port}")
        return done.stdout + done.stderr

    def end(self) -> None:
        self.process.terminate()
        self.process.wait(10)


def session(home: HomeAssistant, gateway: Gateway, checks: Checks) -> None:
    def state(entity: str) -> Any:
        return home.states().get(entity, {}).get("state")

    def attribute(entity: str, name: str) -> Any:
        return home.states().get(entity, {}).get("attributes", {}).get(name)

    def comes(what: str, condition: Callable[[], bool], *evidence: str) -> None:
        met = wait_for(condition, WAKE)
        seen = {e: home.states().get(e) for e in evidence} if not met else ""
        checks.check(what, met, seen)

    found = ["sensor.climate_0_humidity", "sensor.climate_0_co2", "sensor.button_0_temperature_system",
             "climate.thermostat_0", "binary_sensor.thermostat_0_demand", "light.actuator_0_strip",
             "switch.actuator_0_power_relay", "sensor.motion_0_signal"]
    comes("every node is found by itself, with its values",
          lambda: all(state(e) not in (None, "unknown", "unavailable") for e in found), *found)
    comes("what happens is there too", lambda: {"event.button_0_button", "binary_sensor.motion_0_motion"}
          <= home.states().keys())

    relay, strip, thermostat = "switch.actuator_0_power_relay", "light.actuator_0_strip", "climate.thermostat_0"
    home.do("switch.turn_on", relay)
    home.do("light.turn_on", strip, rgb_color=[255, 128, 0], brightness_pct=40)
    home.do("climate.set_temperature", thermostat, temperature=23.5)
    home.do("climate.set_hvac_mode", thermostat, hvac_mode="heat")
    comes("a relay is switched", lambda: state(relay) == "on", relay)
    comes("a strip shines in a colour", lambda: state(strip) == "on" and attribute(strip, "brightness") == 102
          and attribute(strip, "rgb_color") == [255, 128, 0], strip)
    home.do("light.turn_on", strip, effect="fire")
    comes("and plays an effect", lambda: attribute(strip, "effect") == "fire", strip)
    comes("a thermostat takes its temperature and its mode",
          lambda: state(thermostat) == "heat" and attribute(thermostat, "temperature") == 23.5, thermostat)

    gateway.nodes("rename", "climate:0", "kitchen")
    gateway.nodes("remove", "button:0")
    humidity = "sensor.climate_0_humidity"
    comes("a node that is renamed is so here", lambda: attribute(humidity, "friendly_name") == "kitchen Humidity",
          humidity)
    comes("and one that is removed is gone", lambda: not any("button_0" in e for e in home.states()))

    log = run("docker", "logs", NAME)
    wrong = [line for line in (log.stdout + log.stderr).splitlines()
             if "mqtt" in line and ("ERROR" in line or "WARNING" in line)]
    checks.check("Home Assistant had nothing to complain about", not wrong, "\n      ".join(wrong))
    gateway.end()
    comes("without its gateway a node is unavailable", lambda: state(relay) == "unavailable", relay)


def main() -> int:
    if shutil.which("docker") is None:
        sys.exit("docker is not on PATH")
    subprocess.run(["cargo", "build", "--locked", "-p", "tower-cli"], cwd=REPO, check=True)
    subprocess.run(["docker", "pull", "--quiet", IMAGE], check=True)
    tmp = Path(tempfile.mkdtemp(prefix="tower-home-assistant-")).resolve()
    (tmp / "config").mkdir()
    checks, home, gateway = Checks(), HomeAssistant(tmp / "config"), Gateway(tmp)
    keep = "--keep" in sys.argv
    try:
        if not wait_for(home.is_up, START):
            sys.exit("Home Assistant did not start")
        home.connect(gateway.port)
        if keep:
            print(f"Home Assistant: {home.base} (the user {USER}, the password {PASSWORD})")
            print(f"the gateway's broker: 127.0.0.1:{gateway.port}; Ctrl-C ends both")
            while True:
                time.sleep(1)
        session(home, gateway, checks)
    except KeyboardInterrupt:
        pass
    finally:
        if gateway.process.poll() is None:
            gateway.end()
        run("docker", "stop", NAME)
        if checks.failed:
            print(f"the gateway's log: {gateway.log_file}")
        else:
            shutil.rmtree(tmp, ignore_errors=True)
    return 1 if checks.failed else 0


if __name__ == "__main__":
    sys.exit(main())
