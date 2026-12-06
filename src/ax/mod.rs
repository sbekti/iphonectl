//! Reading what's on screen through the phone's accessibility service, without installing anything on it.
//!
//! - [`archive`]: NSKeyedArchiver archives, the payload of every message
//! - [`dtx`]: the DTX message format the service speaks
//! - [`session`]: the connection, the handshake, and walking the element tree
//! - [`translator`]: the requests we send and the responses the phone sends back
//! - [`element`]: turning an element's attributes into something an agent can read
//! - [`layout`]: putting the elements in reading order and on screen

mod archive;
mod dtx;
mod element;
mod layout;
mod session;
mod translator;

pub use element::{Element, ElementId};
pub use layout::Screen;
pub use session::{Session, Unresponsive};
pub use translator::Action;
