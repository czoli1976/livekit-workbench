//! "Let a phone join": a code to scan, for the Android receiver.

use std::time::Duration;

use eframe::egui::{self, Color32, RichText, Sense, Vec2};

use super::{widgets, App};
use crate::phone::{self, Code, PhoneServer};
use crate::profiles::ProfileKind;
use crate::session::{self, Phase};

/// To scan the code and join. A call that is on goes on after that.
const TOKEN_TIME: Duration = Duration::from_secs(3600);

#[derive(Default)]
pub struct PhonePanel {
    server: Option<PhoneServer>,
    /// This computer, as the phone reaches it.
    address: String,
    shown: Option<Invitation>,
    note: String,
}

struct Invitation {
    room: String,
    link: String,
    code: Option<Code>,
}

impl App {
    pub(super) fn phone_ui(&mut self, ui: &mut egui::Ui, phase: Phase) {
        let weak = widgets::weak(ui);
        ui.label(RichText::new("Let an Android phone join").strong());
        ui.label(
            RichText::new("For the AV2 Android receiver. Relay sends video directly; Routed sends it through our AV2X SFU. The phone needs to reach the server and the phone-link page.")
                .small()
                .color(weak),
        );
        let room = self.session.shared.lock().room.clone();
        if !phase.connected() || self.phone.shown.as_ref().is_some_and(|s| s.room != room) {
            self.phone.shown = None;
        }
        let reason = match &self.connection {
            Some((p, _)) if phase.connected() => (p.kind == ProfileKind::LocalDev
                && !p.local.bind_all)
                .then_some("Turn on \"Bind to all interfaces\" in the Local dev profile and restart the server: a phone cannot reach it now. Its key and secret are public, so do this only on a network you trust."),
            _ => Some("Connect first: the phone joins the current room."),
        };
        ui.horizontal_wrapped(|ui| {
            if self.phone.address.is_empty() {
                self.phone.address = phone::local_address().unwrap_or_default();
            }
            ui.label("This computer's address");
            ui.add(egui::TextEdit::singleline(&mut self.phone.address).desired_width(130.0))
                .on_hover_text("Change it if a VPN makes this the wrong one.");
            let ready = reason.is_none() && !self.phone.address.trim().is_empty();
            if ui
                .add_enabled(ready, egui::Button::new("Show code"))
                .on_disabled_hover_text(reason.unwrap_or("Enter the address first."))
                .clicked()
            {
                self.invite_phone(room);
            }
            if self.phone.server.is_some() && ui.button("Stop").clicked() {
                self.phone.server = None;
                self.phone.shown = None;
            }
        });
        if let (Some(reason), true) = (reason, phase.connected()) {
            ui.label(RichText::new(reason).small().color(weak));
        }
        if let Some(shown) = &self.phone.shown {
            if let Some(code) = &shown.code {
                draw(ui, code);
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("Copy phone link").clicked() {
                    ui.ctx().copy_text(shown.link.clone());
                }
                ui.label(
                    RichText::new(
                        "Scan it with the phone's camera. It works for one phone, for an hour.",
                    )
                    .small()
                    .color(weak),
                );
            });
            if !phone::apk_is_built() {
                ui.label(
                    RichText::new("The app is not built, so the page cannot install it. Run android/build.sh.")
                        .small()
                        .color(weak),
                );
            }
        }
        if !self.phone.note.is_empty() {
            ui.label(RichText::new(&self.phone.note).small().color(weak));
        }
        ui.checkbox(
            &mut self.own_relay_video,
            "Receive my own relay video here",
        )
        .on_hover_text("From the next connect on. Each receiver takes its own encoder, so turn this off to leave the processor to the phone's video.");
    }

    fn invite_phone(&mut self, room: String) {
        let Some((profile, secret)) = self.connection.clone() else {
            return;
        };
        self.phone.note.clear();
        self.phone.shown = None;
        if self.phone.server.is_none() {
            match PhoneServer::start() {
                Ok(s) => self.phone.server = Some(s),
                Err(e) => self.phone.note = format!("Could not start the page's server: {e}"),
            }
        }
        let Some(server) = &self.phone.server else {
            return;
        };
        let address = self.phone.address.trim();
        let url = match profile.kind {
            ProfileKind::LocalDev => format!("ws://{address}:{}", profile.local.port),
            ProfileKind::Remote => profile.connect_url(),
        };
        self.invites += 1;
        let identity = format!("phone-{}", self.invites);
        match session::viewer_token(&profile.api_key, &secret, &room, &identity, TOKEN_TIME) {
            Ok(token) => {
                let path = self
                    .session
                    .shared
                    .lock()
                    .active_publish
                    .as_ref()
                    .map_or(self.form.av2.path, |p| p.av2.path);
                let link = server.link(address, &url, &token, path);
                self.phone.shown = Some(Invitation {
                    room,
                    code: Code::new(&link),
                    link,
                });
            }
            Err(e) => self.phone.note = format!("Could not create a token: {e:#}"),
        }
    }
}

/// Dark on white in both themes, with the quiet edge that scanners need.
fn draw(ui: &mut egui::Ui, code: &Code) {
    const DOT: f32 = 4.0;
    const EDGE: usize = 4;
    let side = (code.width + 2 * EDGE) as f32 * DOT;
    let (area, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    let painter = ui.painter_at(area);
    painter.rect_filled(area, 0.0, Color32::WHITE);
    for (i, _) in code.dark.iter().enumerate().filter(|(_, dark)| **dark) {
        let at = Vec2::new(
            (i % code.width + EDGE) as f32 * DOT,
            (i / code.width + EDGE) as f32 * DOT,
        );
        painter.rect_filled(
            egui::Rect::from_min_size(area.min + at, Vec2::splat(DOT)),
            0.0,
            Color32::BLACK,
        );
    }
}
