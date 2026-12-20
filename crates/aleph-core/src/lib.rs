//! The AlephWM model and its behaviour rules, without any display code.
//!
//! Every screen owns numbered desktops; each desktop is an infinite canvas with its own
//! view (centre and zoom). A window lives on exactly one desktop, or is pinned to one
//! screen. The compositor feeds events into a [`World`] and applies the [`Effect`]s it
//! returns.

pub mod binds;
pub mod geom;
pub mod layout;
pub mod model;
pub mod view;
mod world;

pub use geom::{Insets, Point, Rect, Size};
pub use model::{
    Desktop, DesktopId, Home, LaunchId, NewWindow, Output, OutputId, OutputIdentity, OutputStatus, Window, WindowId,
};
pub use view::{View, Viewport};
pub use world::{Effect, Visible, VisibleKind, World};
