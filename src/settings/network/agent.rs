use std::{
    future::{pending, poll_fn},
    pin::Pin,
};

use zbus::{
    MatchRule, Message, MessageStream, Variant, export::futures_core::Stream, message::Type,
};

use super::{
    AccessPoint, NM, NetworkManager, OwnedObjectPath, PSK_NOT_SAVED, REQUEST_TIMEOUT, ReadSettings,
    Selection, Settings, WIFI, WIFI_SECURITY, array_setting, setting, timeout,
};

const AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
const AGENT: &str = "org.freedesktop.NetworkManager.SecretAgent";
const MANAGER_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";
const MANAGER: &str = "org.freedesktop.NetworkManager.AgentManager";
const NO_SECRETS: &str = "org.freedesktop.NetworkManager.SecretAgent.NoSecrets";
const USER_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.UserCanceled";
const ALLOW_INTERACTION: u32 = 1;
const USER_REQUESTED: u32 = 4;

pub(super) struct SecretAgent<'a> {
    nm: &'a NetworkManager,
    scope: Scope<'a>,
    password: &'a str,
}

struct Scope<'a> {
    uuid: &'a str,
    ssid: &'a [u8],
    bssid: [u8; 6],
    interface: &'a str,
    method: &'static str,
}

impl Scope<'_> {
    fn matches(&self, settings: &ReadSettings, path: &OwnedObjectPath, requested: &str) -> bool {
        requested == WIFI_SECURITY
            && path
                .as_str()
                .strip_prefix("/org/freedesktop/NetworkManager/Settings/")
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
            && setting::<&str>(settings, "connection", "uuid") == Some(self.uuid)
            && setting::<&str>(settings, "connection", "type") == Some(WIFI)
            && setting::<&str>(settings, "connection", "interface-name") == Some(self.interface)
            && setting::<&str>(settings, WIFI, "mode") == Some("infrastructure")
            && array_setting::<u8>(settings, WIFI, "ssid").as_deref() == Some(self.ssid)
            && array_setting::<u8>(settings, WIFI, "bssid").as_deref() == Some(&self.bssid)
            && setting::<&str>(settings, WIFI_SECURITY, "key-mgmt") == Some(self.method)
            && array_setting::<String>(settings, WIFI_SECURITY, "proto")
                .is_some_and(|protocols| protocols == ["rsn"])
            && setting::<u32>(settings, WIFI_SECURITY, "psk-flags") == Some(PSK_NOT_SAVED)
    }
}

impl<'a> SecretAgent<'a> {
    pub(super) fn new(
        nm: &'a NetworkManager,
        uuid: &'a str,
        selection: &'a Selection,
        target: &'a AccessPoint,
        method: &'static str,
        password: &'a str,
    ) -> Self {
        Self {
            nm,
            scope: Scope {
                uuid,
                ssid: &selection.ssid,
                bssid: target.bssid,
                interface: &target.interface,
                method,
            },
            password,
        }
    }

    pub(super) async fn listen(&self) -> zbus::Result<MessageStream> {
        let rule = MatchRule::builder()
            .msg_type(Type::MethodCall)
            .sender(self.nm.owner.as_str())
            .interface(AGENT)
            .path(AGENT_PATH)
            .build()?;
        MessageStream::for_match_rule(rule, &self.nm.connection, None).await
    }

    pub(super) async fn register(&self) -> zbus::Result<()> {
        let identifier = format!("{NM}.Tivi.{}", self.scope.uuid);
        self.nm
            .call(
                MANAGER_PATH,
                MANAGER,
                "RegisterWithCapabilities",
                &(identifier, 0u32),
            )
            .await
    }

    pub(super) async fn serve(&self, mut stream: MessageStream) {
        let mut served = false;
        while let Some(Ok(message)) = poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await {
            let _ = timeout(REQUEST_TIMEOUT, self.respond(&message, &mut served)).await;
        }
        // The transaction owns the outcome, including an in-flight save.
        pending::<()>().await;
    }

    async fn respond(&self, message: &Message, served: &mut bool) {
        let call = message.header();
        if !trusted_call(&call, self.nm.owner.as_str()) {
            return;
        }
        let conn = &self.nm.connection;
        let request = match call.member().map(|member| member.as_str()) {
            Some("GetSecrets") => assess_request(&self.scope, message, *served),
            Some("CancelGetSecrets") => {
                let _ = conn.reply(&call, &()).await;
                return;
            }
            _ => Request::NoSecrets,
        };
        match request {
            Request::Supply => {
                let secrets = Settings::from([(
                    WIFI_SECURITY,
                    [("psk", Variant::from(self.password))].into(),
                )]);
                *served = true;
                let _ = conn.reply(&call, &(secrets,)).await;
            }
            Request::NoSecrets | Request::Canceled => {
                let name = if request == Request::Canceled {
                    USER_CANCELED
                } else {
                    NO_SECRETS
                };
                let _ = conn
                    .reply_error(
                        &call,
                        name,
                        &("No Wi-Fi secret is available for this request",),
                    )
                    .await;
            }
        }
    }
}

fn trusted_call(call: &zbus::message::Header<'_>, owner: &str) -> bool {
    call.message_type() == Type::MethodCall
        && call.sender().is_some_and(|sender| sender.as_str() == owner)
        && call
            .interface()
            .is_some_and(|iface| iface.as_str() == AGENT)
        && call.path().is_some_and(|path| path.as_str() == AGENT_PATH)
}

#[derive(Debug, PartialEq, Eq)]
enum Request {
    Supply,
    NoSecrets,
    Canceled,
}

fn assess_request(scope: &Scope<'_>, message: &Message, served: bool) -> Request {
    // Never include decode errors or remote body values in an error response.
    let Ok((settings, path, requested, hints, flags)) =
        message
            .body()
            .deserialize::<(ReadSettings, OwnedObjectPath, String, Vec<String>, u32)>()
    else {
        return Request::NoSecrets;
    };
    if !scope.matches(&settings, &path, &requested) {
        return Request::NoSecrets;
    }
    if served
        || flags & ALLOW_INTERACTION == 0
        || flags & !(ALLOW_INTERACTION | USER_REQUESTED) != 0
        || hints.iter().any(|hint| hint != "psk")
    {
        return Request::Canceled;
    }
    Request::Supply
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::network::{Profile, new_settings};

    #[test]
    fn agent_accepts_only_pinned_daemon_method_calls() {
        let request = |sender, iface, path| {
            Message::method_call(path, "GetSecrets")
                .sender(sender)
                .interface(iface)
                .build(&())
                .unwrap()
        };
        assert!(trusted_call(
            &request(":1.2", AGENT, AGENT_PATH).header(),
            ":1.2"
        ));
        assert!(!trusted_call(
            &request(":1.3", AGENT, AGENT_PATH).header(),
            ":1.2"
        ));
        assert!(!trusted_call(
            &request(":1.2", "com.test.Agent", AGENT_PATH).header(),
            ":1.2"
        ));
        assert!(!trusted_call(
            &request(":1.2", AGENT, "/wrong").header(),
            ":1.2"
        ));
    }

    #[test]
    fn agent_provides_only_one_exact_scoped_personal_wifi_secret() {
        let uuid = "12345678-abcd-4cda-b012-123456789abc";
        let path = OwnedObjectPath::try_from("/org/freedesktop/NetworkManager/Settings/2").unwrap();
        let target = AccessPoint {
            device: OwnedObjectPath::try_from("/dev/2").unwrap(),
            path: OwnedObjectPath::try_from("/ap/2").unwrap(),
            interface: "wlan0".into(),
            bssid: [2, 0, 0, 0, 0, 1],
            security: None,
            signal: 80,
            device_connected: false,
            current: false,
        };
        let ssid = b"some\xff";
        let scope = Scope {
            uuid,
            ssid,
            bssid: target.bssid,
            interface: "wlan0",
            method: "wpa-psk",
        };
        let trial = || new_settings(uuid, "tivi", ssid, &target, Profile::Trial(Some("wpa-psk")));
        let get_secrets = |settings: Settings<'_>, requested: &str, hints: &[&str], flags: u32| {
            Message::method_call(AGENT_PATH, "GetSecrets")
                .build(&(settings, &path, requested, hints, flags))
                .unwrap()
        };
        let exact = get_secrets(
            trial(),
            WIFI_SECURITY,
            &["psk"],
            ALLOW_INTERACTION | USER_REQUESTED,
        );
        assert_eq!(assess_request(&scope, &exact, false), Request::Supply);
        assert_eq!(assess_request(&scope, &exact, true), Request::Canceled);
        for (requested, hints, flags, result) in [
            ("connection", ["psk"], ALLOW_INTERACTION, Request::NoSecrets),
            (WIFI_SECURITY, ["otp"], ALLOW_INTERACTION, Request::Canceled),
            (WIFI_SECURITY, ["psk"], 0, Request::Canceled),
            (WIFI_SECURITY, ["psk"], 3, Request::Canceled),
        ] {
            let msg = get_secrets(trial(), requested, &hints, flags);
            assert_eq!(assess_request(&scope, &msg, false), result);
        }
        for (group, key, value) in [
            ("connection", "uuid", Variant::from("wrong")),
            ("connection", "interface-name", Variant::from("wlan1")),
            (WIFI, "ssid", Variant::from(b"some\xef\xbf\xbd".as_slice())),
            (
                WIFI,
                "bssid",
                Variant::from([2u8, 0, 0, 0, 0, 2].as_slice()),
            ),
            (WIFI_SECURITY, "key-mgmt", Variant::from("sae")),
            (WIFI_SECURITY, "proto", Variant::from(vec!["wpa"])),
            (WIFI_SECURITY, "psk-flags", Variant::from(0u32)),
        ] {
            let mut settings = trial();
            settings.get_mut(group).unwrap().insert(key, value);
            let msg = get_secrets(settings, WIFI_SECURITY, &[], ALLOW_INTERACTION);
            assert_eq!(assess_request(&scope, &msg, false), Request::NoSecrets);
        }
        let malformed = Message::method_call(AGENT_PATH, "GetSecrets")
            .build(&("synthetic secret in malformed request",))
            .unwrap();
        assert_eq!(
            assess_request(&scope, &malformed, false),
            Request::NoSecrets
        );
    }
}
