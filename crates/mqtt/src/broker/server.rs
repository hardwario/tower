//! rmqtt, set up as the embedded broker: MQTT 3.1.1 and 5 without TLS on one loopback port, behind
//! the [`front`](super::front) that owns the public one.
//!
//! rmqtt is built to carry a large site. What a broker inside a desktop program needs otherwise is set
//! here:
//!
//! - **Its check of the computer's load is off.** It would refuse every client while the processor is
//!   busy, with a build of the firmware say.
//! - **Limits for a long-lived process**: the sessions, the messages that wait for one of them, the
//!   retained messages, the size of a packet. rmqtt allows a million of most of them.
//! - **The login, and what may be published to** ([`Gate`]): rmqtt does not look whether a topic is one.
//! - **The retained messages** ([`Retained`]) are ours: rmqtt leaves them to a plug-in, and without one
//!   it keeps none.
//! - **One copy of a message for each client** ([`OneCopy`]), however many of its subscriptions match.
//! - `MqttServer::run`, never `start`, which ends the whole process when the server fails.
//!
//! Its TLS is not built in: that is rustls and PEM files, and the certificate here is a PKCS#12 file
//! that the platform's own TLS reads, like that of every other connection of ours.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use rmqtt::context::ServerContext;
use rmqtt::hook::{Handler, HookResult, Parameter, ReturnType, Type};
use rmqtt::net::Builder;
use rmqtt::retain::RetainStorage;
use rmqtt::server::MqttServer;
use rmqtt::topic::Topic;
use rmqtt::types::{AuthResult, ConnectInfo, LastWill, PublishAclResult, Retain, TopicFilter, TopicName};
use tokio::sync::RwLock;

use super::router::OneCopy;
use crate::link::MAX_PAYLOAD;
use crate::login::Credentials;
use crate::topics;

/// Sessions, with those of clients that are away and come back to theirs (`clean session` off).
pub(crate) const MAX_SESSIONS: isize = 128;

/// Messages that wait for one client; the oldest go first when it does not keep up. More than the
/// retained messages of a full network (16 nodes of up to 30 topics each, and the gateway's own), which
/// a client that subscribes to the whole tree is sent at once.
pub(crate) const MAX_WAITING: usize = 2000;

/// Retained messages in all. Far more than any network has: it bounds the memory that one client in a
/// loop can take.
pub(crate) const MAX_RETAINED: usize = 10_000;

/// A server with this `login` (`None`: anonymous), bound to a free loopback port and not running yet.
/// A client that connects now waits until it does.
pub async fn bind(login: Option<Credentials>) -> rmqtt::Result<(MqttServer, SocketAddr)> {
    let listener = Builder::new()
        .name("tower")
        .laddr((Ipv4Addr::LOCALHOST, 0).into())
        .nodelay(true)
        // With it on, whoever has no user name is let in unasked: the `Gate` decides that.
        .allow_anonymous(false)
        .max_packet_size(u32::try_from(MAX_PAYLOAD)?)
        .max_mqueue_len(MAX_WAITING)
        .bind()?
        .tcp()?;
    let addr = listener.local_addr()?;

    let context = ServerContext::new()
        .busy_check_enable(false)
        .mqtt_max_sessions(MAX_SESSIONS)
        .build()
        .await;
    *context.extends.retain_mut().await = Box::new(Retained::default());
    *context.extends.router_mut().await = Box::new(OneCopy::new(&context));
    let hooks = context.extends.hook_mgr().register();
    for what in [Type::ClientAuthenticate, Type::MessagePublishCheckAcl] {
        hooks.add(what, Box::new(Gate { login: login.clone() })).await;
    }
    hooks.start().await;
    Ok((MqttServer::new(context).listener(listener).build(), addr))
}

/// Who gets in, and what they publish to.
struct Gate {
    /// The one account there is; `None`: everybody gets in, with any login or none.
    login: Option<Credentials>,
}

impl Gate {
    fn admits(&self, client: &ConnectInfo) -> AuthResult {
        let known = self.login.as_ref().is_none_or(|l| {
            let (user, password) = (client.username(), client.password());
            user.zip(password).is_some_and(|(u, p)| l.is(u.as_bytes(), p))
        });
        let will = match client.last_will() {
            Some(LastWill::V3(will)) => Some(&will.topic),
            Some(LastWill::V5(will)) => Some(&will.topic),
            None => None,
        };
        if !known {
            AuthResult::BadUsernameOrPassword
        } else if will.is_some_and(|topic| !topics::is_publishable(topic)) {
            AuthResult::NotAuthorized
        } else {
            AuthResult::Allow(false, None)
        }
    }
}

#[async_trait::async_trait]
impl Handler for Gate {
    async fn hook(&self, parameter: &Parameter, _: Option<HookResult>) -> ReturnType {
        let result = match parameter {
            Parameter::ClientAuthenticate(client) => HookResult::AuthResult(self.admits(client)),
            Parameter::MessagePublishCheckAcl(_, publish) if !topics::is_publishable(&publish.topic) => {
                // MQTT 3.1.1 has no other answer to it than to close the connection.
                HookResult::PublishAclResult(PublishAclResult::rejected(true, None))
            }
            _ => return (true, None),
        };
        (false, Some(result))
    }
}

/// The last retained message of every topic, in the order of the topics, in memory.
#[derive(Default)]
struct Retained(RwLock<BTreeMap<TopicName, Kept>>);

struct Kept {
    message: Retain,
    /// Only for a client of MQTT 5 that said how long its message holds. The expiry that
    /// [`RetainStorage::set`] is called with is not that: without a word of the client it is the
    /// listener's (five minutes), which is for the messages that wait for a client.
    until: Option<Instant>,
}

impl Kept {
    fn holds(&self) -> bool {
        self.until.is_none_or(|until| Instant::now() < until)
    }
}

#[async_trait::async_trait]
impl RetainStorage for Retained {
    fn enable(&self) -> bool {
        true
    }

    async fn set(&self, topic: &TopicName, message: Retain, _: Option<Duration>) -> rmqtt::Result<()> {
        let mut kept = self.0.write().await;
        if message.publish.payload.is_empty() {
            kept.remove(topic);
            return Ok(());
        }
        if kept.len() >= MAX_RETAINED && !kept.contains_key(topic) {
            kept.retain(|_, k| k.holds());
            if kept.len() >= MAX_RETAINED {
                return Err(rmqtt::Error::msg("too many retained messages"));
            }
        }
        let holds = message.publish.properties.as_ref();
        let until = holds
            .and_then(|p| p.message_expiry_interval)
            .and_then(|s| Instant::now().checked_add(Duration::from_secs(s.get().into())));
        kept.insert(topic.clone(), Kept { message, until });
        Ok(())
    }

    async fn get(&self, filter: &TopicFilter) -> rmqtt::Result<Vec<(TopicName, Retain)>> {
        let filter: Topic = filter.parse()?;
        let kept = self.0.read().await;
        Ok(kept
            .iter()
            .filter(|(topic, k)| k.holds() && filter.matches_str(topic))
            .map(|(topic, k)| (topic.clone(), k.message.clone()))
            .collect())
    }

    async fn count(&self) -> isize {
        isize::try_from(self.0.read().await.len()).unwrap_or(isize::MAX)
    }

    async fn max(&self) -> isize {
        MAX_RETAINED as isize
    }
}
