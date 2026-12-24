use efeengine_core::input::{ElementState, InputEvent, InputEventKind, Key, KeyCode, Modifiers, MouseButton, NamedKey};
use efeengine_ui::*;

/// Window size, logical and physical px.
pub const SIZE: (u32, u32) = (640, 480);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    #[cfg(feature = "fallback")]
    Fallback,
    #[cfg(feature = "iced")]
    Iced,
}

/// `both!(scenario)`: a test per compiled-in backend of `fn scenario(Kind)`.
macro_rules! both {
    ($name:ident) => {
        mod $name {
            #[cfg(feature = "fallback")]
            #[test]
            fn fallback() {
                super::$name($crate::harness::Kind::Fallback);
            }

            #[cfg(feature = "iced")]
            #[test]
            #[ignore = "needs a GPU (wgpu adapter)"]
            fn iced() {
                super::$name($crate::harness::Kind::Iced);
            }
        }
    };
}
pub(crate) use both;
