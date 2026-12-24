use efeengine_core::engine::types::TypeError;

#[derive(Debug)]
pub enum NetError {
    /// `MultiplayerPlugin` was not added, or with another input type or role.
    NoPlugin,
    /// Component registration failed.
    Type(TypeError),
    /// The component's layout cannot be described as a wire schema.
    Schema(String),
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPlugin => f.write_str("MultiplayerPlugin for this role and input type is not added"),
            Self::Type(e) => e.fmt(f),
            Self::Schema(s) => write!(f, "no wire schema: {s}"),
        }
    }
}

impl std::error::Error for NetError {}

impl From<TypeError> for NetError {
    fn from(e: TypeError) -> Self {
        Self::Type(e)
    }
}
