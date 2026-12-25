//! NFC controller state through `org.phonewave.Nfc1` on the system bus.
//! Settings reads the current state on connect, follows `StateChanged` and
//! `TagDetected` signals, and toggles controller power through a `Link`.

use std::time::Duration;

use async_channel::Sender;
use futures_lite::{FutureExt, StreamExt};
use zbus::fdo::DBusProxy;
use zbus::{Connection, MatchRule, MessageStream};

const NAME: &str = "org.phonewave.Nfc1";
const PATH: &str = "/org/phonewave/Nfc";
const INTERFACE: &str = "org.phonewave.Nfc1";
const RETRY: Duration = Duration::from_secs(2);

/// Snapshot of the NFC controller and the most recently detected tag.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub present: bool,
    pub powered: bool,
    pub polling: bool,
    pub last_uid: String,
    pub last_proto: String,
    pub last_atqa: String,
    pub last_sak: String,
    pub last_seen_unix: u64,
}

impl State {
    fn from_dbus(
        (present, powered, polling, last_uid, last_proto, last_seen_unix): (
            bool,
            bool,
            bool,
            String,
            String,
            u64,
        ),
    ) -> Self {
        Self {
            present,
            powered,
            polling,
            last_uid,
            last_proto,
            last_atqa: String::new(),
            last_sak: String::new(),
            last_seen_unix,
        }
    }

    fn apply_state_changed(&mut self, powered: bool, polling: bool) {
        self.powered = powered;
        self.polling = polling;
    }

    fn apply_tag_detected(&mut self, uid: String, proto: String, atqa: String, sak: String) {
        self.last_uid = uid;
        self.last_proto = proto;
        self.last_atqa = atqa;
        self.last_sak = sak;
    }
}

/// Handle to the system-bus NFC service.
#[derive(Clone)]
pub struct Link {
    bus: Connection,
}

impl Link {
    /// Reads the current NFC controller state.
    pub async fn get_state(&self) -> zbus::Result<State> {
        let reply = self
            .bus
            .call_method(Some(NAME), PATH, Some(INTERFACE), "GetState", &())
            .await?;
        let raw = reply
            .body()
            .deserialize::<(bool, bool, bool, String, String, u64)>()?;
        Ok(State::from_dbus(raw))
    }

    /// Powers the NFC controller on or off.
    pub async fn set_powered(&self, on: bool) -> zbus::Result<bool> {
        let reply = self
            .bus
            .call_method(Some(NAME), PATH, Some(INTERFACE), "SetPowered", &(on,))
            .await?;
        reply.body().deserialize::<bool>()
    }
}

/// Watches the NFC service for as long as `updates` is open, sending `None`
/// while the daemon is not running on the system bus.
pub async fn watch(updates: Sender<Option<(Link, State)>>) {
    loop {
        if let Err(error) = watch_service(&updates).await {
            if updates.is_closed() {
                return;
            }
            eprintln!("settings: watching NFC service: {error}");
            let _ = updates.send(None).await;
            async_io::Timer::after(RETRY).await;
        }
    }
}

/// Watches one lifetime of the NFC service until it starts or stops.
async fn watch_service(updates: &Sender<Option<(Link, State)>>) -> zbus::Result<()> {
    let send = |update| async move {
        updates
            .send(update)
            .await
            .map_err(|_| zbus::Error::Failure("the window is gone".into()))
    };
    let bus = Connection::system().await?;
    let dbus = DBusProxy::new(&bus).await?;
    let mut owners = dbus
        .receive_name_owner_changed_with_args(&[(0, NAME)])
        .await?;
    if !dbus.name_has_owner(NAME.try_into()?).await? {
        send(None).await?;
        owners.next().await;
        return Ok(());
    }
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(NAME)?
        .path(PATH)?
        .interface(INTERFACE)?
        .build();
    let mut signals = MessageStream::for_match_rule(rule, &bus, Some(64)).await?;
    let link = Link { bus };
    let mut state = link.get_state().await?;
    send(Some((link.clone(), state.clone()))).await?;

    loop {
        let next = async { signals.next().await.map(Some) }
            .or(async { owners.next().await.map(|_| None) })
            .await;
        let Some(Some(message)) = next else {
            return Ok(());
        };
        let Ok(message) = message else {
            continue;
        };
        let header = message.header();
        let member = header.member().map(|name| name.as_str());
        match member {
            Some("StateChanged") => {
                if let Ok((powered, polling)) = message.body().deserialize::<(bool, bool)>() {
                    state.apply_state_changed(powered, polling);
                    send(Some((link.clone(), state.clone()))).await?;
                }
            }
            Some("TagDetected") => {
                if let Ok((uid, proto, atqa, sak)) =
                    message.body().deserialize::<(String, String, String, String)>()
                {
                    state.apply_tag_detected(uid, proto, atqa, sak);
                    send(Some((link.clone(), state.clone()))).await?;
                }
            }
            _ => {
                let mut refreshed = link.get_state().await?;
                if refreshed.last_uid == state.last_uid {
                    refreshed.last_atqa = state.last_atqa.clone();
                    refreshed.last_sak = state.last_sak.clone();
                }
                state = refreshed;
                send(Some((link.clone(), state.clone()))).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_state_from_dbus_and_signals() {
        let mut state = State::from_dbus((
            true,
            false,
            false,
            String::new(),
            String::new(),
            0,
        ));
        assert!(state.present);
        assert!(!state.powered);
        assert!(!state.polling);

        state.apply_state_changed(true, true);
        assert!(state.powered);
        assert!(state.polling);

        state.apply_tag_detected(
            "04:A1:B2:C3".to_owned(),
            "NFC-A".to_owned(),
            "00:04".to_owned(),
            "08".to_owned(),
        );
        assert_eq!(state.last_uid, "04:A1:B2:C3");
        assert_eq!(state.last_proto, "NFC-A");
        assert_eq!(state.last_atqa, "00:04");
        assert_eq!(state.last_sak, "08");
    }
}
