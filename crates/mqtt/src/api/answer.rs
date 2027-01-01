//! What the gateway answers: the response on `gateway/rsp/{id}`, and the result of every operation that
//! has one.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tower_protocol::mgmt::Band;

use super::{Error, ErrorCode, NodeKey};

/// The response to one request: `{"id","ok":true,"result"}` (without a `result` where the operation has
/// none) or `{"id","ok":false,"error":{"code","message"}}`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Response {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub result: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
}

impl Response {
    pub fn new(id: String, outcome: Result<Value, Error>) -> Self {
        let (result, error) = match outcome {
            Ok(result) => (result, None),
            Err(error) => (Value::Null, Some(error)),
        };
        Self {
            id,
            ok: error.is_none(),
            result,
            error,
        }
    }

    /// Its result as `T` (`()` for an operation without one), or why there is none.
    pub fn into_result<T: DeserializeOwned>(self) -> Result<T, Error> {
        if !self.ok {
            return Err(self.error.unwrap_or_else(|| ErrorCode::Failed.into()));
        }
        serde_json::from_value(self.result).map_err(|e| {
            Error::new(
                ErrorCode::Incomplete,
                format!("an answer that cannot be read: {e}"),
            )
        })
    }
}

/// Of `describe`: the gateway's network, which a node paired by cable must be told.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Network {
    /// The gateway's radio address.
    pub addr: String,
    /// `eu868` or `us915`.
    pub band: String,
    /// `0` to `2`. (On US 915 the gateway hops and does not use it.)
    pub channel: u8,
}

impl Network {
    pub fn band(&self) -> Option<Band> {
        Band::from_name(&self.band)
    }
}

/// Of `node_add`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Added {
    /// The node was registered before: its key is a new one now.
    pub replaced: bool,
}

/// Of `node_key_reveal`: the key, and the counters that must travel with it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RevealedKey {
    pub addr: String,
    pub key: NodeKey,
    /// Above every counter the gateway has sent; [`u32::MAX`]: nobody knows, and the key cannot move.
    pub tx_floor: u32,
    /// The highest counter it took from the node.
    pub rx_floor: u32,
}

/// Of `pairing_open`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PairingEnd {
    /// The node that joined; `null`: none did.
    pub joined: Option<String>,
}

/// An element of `queue_list`: what the dongle holds for a node.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct QueueItem {
    /// The node.
    pub addr: String,
    pub r#ref: u16,
    /// Seconds since it was queued, and for how many it is kept.
    pub age: u32,
    pub ttl: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_response_says_yes_with_a_result_or_no_with_a_reason() {
        let added = Response::new("u1".into(), Ok(serde_json::json!({ "replaced": true })));
        let text = serde_json::to_string(&added).unwrap();
        assert_eq!(text, r#"{"id":"u1","ok":true,"result":{"replaced":true}}"#);
        assert_eq!(added.into_result::<Added>(), Ok(Added { replaced: true }));

        let nothing = Response::new("u1".into(), Ok(Value::Null));
        assert_eq!(
            serde_json::to_string(&nothing).unwrap(),
            r#"{"id":"u1","ok":true}"#
        );
        assert_eq!(nothing.into_result::<()>(), Ok(()));

        let text = r#"{"id":"u1","ok":false,"error":{"code":"full","message":"no room"}}"#;
        let refused: Response = serde_json::from_str(text).unwrap();
        assert_eq!(serde_json::to_string(&refused).unwrap(), text);
        assert_eq!(
            refused.into_result::<Added>(),
            Err(Error::new(ErrorCode::Full, "no room"))
        );
    }

    #[test]
    fn an_answer_of_another_shape_is_an_error_not_a_guess() {
        let odd = Response::new("u1".into(), Ok(serde_json::json!({ "replaced": "yes" })));
        assert_eq!(
            odd.into_result::<Added>().unwrap_err().code,
            ErrorCode::Incomplete
        );
    }
}
