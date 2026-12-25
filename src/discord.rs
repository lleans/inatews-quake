//! Discord's webhooks, whose messages can be edited later: their addresses, and what an edit sends. No I/O.
//! <https://docs.discord.com/developers/resources/webhook>

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::watch::server;

const HOSTS: [&str; 4] = [
    "discord.com",
    "discordapp.com",
    "ptb.discord.com",
    "canary.discord.com",
];

pub fn is_host(host: &str) -> bool {
    HOSTS.iter().any(|known| host.eq_ignore_ascii_case(known))
}

/// `https://discord.com/api/webhooks/<id>/<token>`, as Discord gives it out, perhaps with a query.
pub struct Webhook<'a> {
    /// Up to the token.
    base: &'a str,
    /// Without `wait`. The rest stays: `thread_id` is needed to find the message again.
    query: Vec<&'a str>,
}

impl<'a> Webhook<'a> {
    /// None for every other address, also for Discord's own forms of it that speak Slack (`.../slack`) or GitHub.
    pub fn of(address: &'a str) -> Option<Self> {
        let (_, None) = server(address).filter(|(host, _)| is_host(host))? else {
            return None;
        };
        let address = address.split('#').next()?;
        let (base, query) = address.split_once('?').unwrap_or((address, ""));
        let number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        let mut path = base.split('/').skip(3).peekable();
        let api = path.next() == Some("api");
        path.next_if(|part| part.strip_prefix('v').is_some_and(number));
        let webhook = path.next() == Some("webhooks") && path.next().is_some_and(number);
        let token = path.next().is_some_and(|token| !token.is_empty());
        let named = |pair: &&str| !pair.is_empty() && pair.split('=').next() != Some("wait");
        (api && webhook && token && path.next().is_none()).then(|| Self {
            base,
            query: query.split('&').filter(named).collect(),
        })
    }

    /// Where a new message goes. With `wait`, Discord answers with the message, or with an error if it was not kept.
    pub fn to_send(&self) -> String {
        let query = [self.query.as_slice(), &["wait=true"]].concat();
        format!("{}?{}", self.base, query.join("&"))
    }

    pub fn to_edit(&self, id: &str) -> String {
        let mark = if self.query.is_empty() { "" } else { "?" };
        format!("{}/messages/{id}{mark}{}", self.base, self.query.join("&"))
    }
}

/// The id of the message that Discord answers with. Digits only, as it becomes part of an address.
pub fn message_id(answer: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Message {
        id: String,
    }
    let Message { id } = serde_json::from_slice(answer).ok()?;
    ((1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

/// What an edit sends. Discord keeps what an edit does not name, so a part that the new message lacks is named empty.
pub fn whole(message: &str) -> String {
    let Ok(mut parts) = serde_json::from_str::<Map<String, Value>>(message) else {
        return message.into();
    };
    for part in ["content", "embeds"] {
        parts.entry(part).or_insert(Value::Null);
    }
    Value::Object(parts).to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const PLAIN: &str = "https://discord.com/api/webhooks/123/to-k_En";

    #[test]
    fn where_a_message_goes_and_where_it_is_edited() {
        for (address, send, edit) in [
            (
                PLAIN,
                "https://discord.com/api/webhooks/123/to-k_En?wait=true",
                "https://discord.com/api/webhooks/123/to-k_En/messages/77",
            ),
            (
                "https://discord.com/api/v10/webhooks/123/t?thread_id=9",
                "https://discord.com/api/v10/webhooks/123/t?thread_id=9&wait=true",
                "https://discord.com/api/v10/webhooks/123/t/messages/77?thread_id=9",
            ),
            (
                "HTTPS://PTB.Discord.com/api/webhooks/1/t?wait=false&thread_id=9&&with_components=true#x",
                "HTTPS://PTB.Discord.com/api/webhooks/1/t?thread_id=9&with_components=true&wait=true",
                "HTTPS://PTB.Discord.com/api/webhooks/1/t/messages/77?thread_id=9&with_components=true",
            ),
            (
                "https://discordapp.com/api/webhooks/1/t?wait=true",
                "https://discordapp.com/api/webhooks/1/t?wait=true",
                "https://discordapp.com/api/webhooks/1/t/messages/77",
            ),
        ] {
            let webhook = Webhook::of(address).unwrap();
            assert_eq!(
                (webhook.to_send(), webhook.to_edit("77")),
                (send.into(), edit.into())
            );
        }
    }

    #[test]
    fn every_other_address_is_left_alone() {
        for other in [
            "https://discord.com.evil.example/api/webhooks/1/t",
            "https://evil.example/discord.com/api/webhooks/1/t",
            "https://notdiscord.com/api/webhooks/1/t",
            "https://discord.com:8443/api/webhooks/1/t",
            "https://discord.com/api/webhooks/1/t/slack",
            "https://discord.com/api/webhooks/1/t/github?wait=true",
            "https://discord.com/api/webhooks/1/t/",
            "https://discord.com/api/webhooks/1/",
            "https://discord.com/api/webhooks/1",
            "https://discord.com/api/webhooks/x/t",
            "https://discord.com/api/v/webhooks/1/t",
            "https://discord.com/api/v10/v10/webhooks/1/t",
            "https://discord.com/webhooks/1/t",
            "https://discord.com/?/api/webhooks/1/t",
            "https://discord.com",
            "http://discord.com/api/webhooks/1/t",
            "https://hooks.slack.com/services/T0/B0/x",
            "https://api.telegram.org/bot1:x/sendPhoto",
            "https://a.example/hook",
        ] {
            assert!(Webhook::of(other).is_none(), "{other}");
        }
    }

    #[test]
    fn only_digits_are_taken_as_an_id() {
        let id = |value: Value| {
            message_id(
                json!({ "type": 0, "id": value, "embeds": [] })
                    .to_string()
                    .as_bytes(),
            )
        };
        assert_eq!(
            id("1320123456789012345".into()).as_deref(),
            Some("1320123456789012345")
        );
        for bad in [
            json!(""),
            json!("1/../../2"),
            json!("1?x=2"),
            json!("-1"),
            json!("１"),
            json!("1".repeat(21)),
            json!(5),
            json!(null),
        ] {
            assert_eq!(id(bad.clone()), None, "{bad}");
        }
        for bad in ["", "null", "[]", "{}", "<html>", r#"{"id":"1""#] {
            assert_eq!(message_id(bad.as_bytes()), None, "{bad}");
        }
    }

    #[test]
    fn an_edit_replaces_the_whole_message() {
        let whole = |message: Value| serde_json::from_str::<Value>(&whole(&message.to_string())).unwrap();
        assert_eq!(
            whole(json!({ "content": "M3.1", "embeds": [1], "allowed_mentions": { "parse": [] } })),
            json!({ "content": "M3.1", "embeds": [1], "allowed_mentions": { "parse": [] } })
        );
        assert_eq!(
            whole(json!({ "embeds": [1] })),
            json!({ "content": null, "embeds": [1] })
        );
        assert_eq!(
            whole(json!({ "content": "x" })),
            json!({ "content": "x", "embeds": null })
        );
        assert_eq!(super::whole("[1]"), "[1]");
    }
}
