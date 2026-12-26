#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Channel {
    Stable,
    Dev,
    Latest,
}

pub const CHANNEL: Channel = if cfg!(feature = "dev") {
    Channel::Dev
} else {
    Channel::Stable
};

impl Channel {
    /// The update feed can differ from the build channel used for feature gates.
    pub const DEFAULT_UPDATE: Self = Self::default_update(option_env!("SIDENOTE_DEFAULT_CHANNEL"));

    const fn default_update(value: Option<&str>) -> Self {
        match value {
            Some(value) if matches!(value.as_bytes(), b"latest") => Self::Latest,
            _ => CHANNEL,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_latest_overrides_the_build_channel() {
        assert_eq!(Channel::default_update(Some("latest")), Channel::Latest);
        assert_eq!(Channel::default_update(Some("other")), CHANNEL);
        assert_eq!(Channel::default_update(None), CHANNEL);
    }
}
