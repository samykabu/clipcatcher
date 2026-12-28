//! Turns a document made by a plugin into a PDF file.
//!
//! The plugin's HTML is untrusted. It is cleaned against an allow-list
//! ([`sanitize`]), its pictures are copied from the vault by the hub
//! ([`pictures`]), it is printed in an invisible browser that has no scripts,
//! no network and no way back into the app ([`print`]), and the finished file
//! is moved into place without overwriting anything ([`save`]).

pub mod pictures;
pub mod print;
pub mod sanitize;
pub mod save;
