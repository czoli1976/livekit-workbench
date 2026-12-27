//! Receives AV2 video that a Workbench sends over its relay: joins the room for
//! the call setup, answers the publisher's call, and draws the pictures.

#[cfg(target_os = "android")]
mod android;
mod receiver;
