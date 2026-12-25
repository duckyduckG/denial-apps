//! The NFC page: toggles the NFC controller through `org.phonewave.Nfc1` and
//! shows details of the most recently detected tag.

use denial_look::words::tr;
use denial_look_gpui::{Icon, island};
use gpui::{AsyncApp, Context, Div, SharedString, WeakEntity, prelude::*};

use super::cellular::Info;
use super::{Layer, Settings};
use crate::catalog;
use crate::nfc;

#[derive(Default)]
pub(super) struct Nfc {
    pub(super) state: nfc::State,
    /// None while the NFC service is not running on the system bus.
    pub(super) link: Option<nfc::Link>,
    /// Heard from the NFC service once at least; until then the page stays empty.
    pub(super) read: bool,
    /// A `SetPowered` request is in flight.
    pub(super) asking: bool,
}

impl Settings {
    /// Follows the NFC service for as long as the window lives.
    pub(super) async fn watch_nfc(this: WeakEntity<Self>, cx: &mut AsyncApp) {
        let (updates, received) = async_channel::unbounded();
        let _watch = cx.background_spawn(nfc::watch(updates));
        while let Ok(update) = received.recv().await {
            let taken = this.update(cx, |view, cx| {
                let (link, state) = update.unzip();
                let state = state.unwrap_or_default();
                let present = link.is_some() && state.present;
                view.nfc.state = state;
                view.nfc.link = link;
                view.nfc.read = true;
                catalog::set_nfc(present);
                cx.notify();
            });
            if taken.is_err() {
                return;
            }
        }
    }

    pub(super) fn nfc_summary(&self) -> Option<SharedString> {
        if !self.nfc.read || self.nfc.link.is_none() || !self.nfc.state.present {
            return None;
        }
        if self.nfc.state.powered {
            Some(tr("On").into())
        } else {
            Some(tr("Off").into())
        }
    }

    fn set_nfc_powered(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(link) = self.nfc.link.clone() else {
            return;
        };
        if self.nfc.asking {
            return;
        }
        self.nfc.asking = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = link.set_powered(on).await;
            let _ = this.update(cx, |view, cx| {
                view.nfc.asking = false;
                match result {
                    Ok(true) => {}
                    Ok(false) => view.note("Could not change NFC state", cx),
                    Err(error) => {
                        eprintln!("settings: setting NFC power: {error}");
                        view.note("Could not change NFC state", cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn nfc_page(&self, layer: Layer, cx: &mut Context<Self>) -> Vec<Div> {
        if !self.nfc.read {
            return Vec::new();
        }
        if self.nfc.link.is_none() || !self.nfc.state.present {
            let why = if self.nfc.link.is_none() {
                "The NFC service is not running"
            } else {
                "No NFC controller was found on this device"
            };
            return vec![self.missing(Icon::Network, "NFC unavailable", why)];
        }

        let state = &self.nfc.state;
        let powered = state.powered;
        let detail: SharedString = if state.polling {
            tr("Listening for tags").into()
        } else if powered {
            tr("On").into()
        } else {
            tr("Off").into()
        };

        let toggle_row = self
            .row(
                "nfc-toggle",
                Some(Icon::Network),
                "Use NFC",
                Some(detail),
                (true, true),
            )
            .child(self.toggle(powered));
        let live = layer.live() && !self.nfc.asking;
        let toggle_row = self.live(toggle_row, live, cx, move |this, _, cx| {
            this.set_nfc_powered(!powered, cx)
        });

        let mut parts = vec![island(&self.look).child(toggle_row)];

        if powered && !state.last_uid.is_empty() {
            let mut rows = vec![Info::Value("UID", state.last_uid.clone())];
            if !state.last_proto.is_empty() {
                rows.push(Info::Value("Protocol", state.last_proto.clone()));
            }
            if !state.last_atqa.is_empty() {
                rows.push(Info::Value("ATQA", state.last_atqa.clone()));
            }
            if !state.last_sak.is_empty() {
                rows.push(Info::Value("SAK", state.last_sak.clone()));
            }
            parts.push(self.chip_row("Last detected tag"));
            parts.push(self.info_island(rows));
        }

        parts
    }
}
