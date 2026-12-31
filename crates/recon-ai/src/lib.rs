//! The model side of Recon. One long-lived `codex app-server`, talked to on
//! its own thread; a small set of tools answered from the local index; and
//! the rules for what may be sent. The model sees handles and outlines and
//! asks for source by exact span. Every limit is enforced here, in code, and
//! none is left to the prompt.

pub mod broker;
pub mod cards;
pub mod codex;
pub mod session;
pub mod timeline;
pub mod tools;

pub use broker::{Topic, Turn};
pub use session::{Ask, Event, Kind, Options, Sent, Session, Usage};
