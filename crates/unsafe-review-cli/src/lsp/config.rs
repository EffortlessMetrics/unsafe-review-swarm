use serde_json::Value;

#[derive(Clone, Debug)]
pub(super) struct LspConfig {
    pub(super) mode: String,
    pub(super) base: Option<String>,
    pub(super) max_cards: Option<usize>,
    pub(super) refresh_on_initialize: bool,
    pub(super) refresh_on_open: bool,
    pub(super) refresh_on_save: bool,
    /// Invalid values that were replaced by their defaults.
    pub(super) warnings: Vec<String>,
}

impl Default for LspConfig {
    fn default() -> Self {
        Self {
            mode: "repo".to_string(),
            base: None,
            max_cards: None,
            refresh_on_initialize: true,
            refresh_on_open: false,
            refresh_on_save: true,
            warnings: Vec::new(),
        }
    }
}

pub(super) fn parse_config(v: Value) -> LspConfig {
    v.get("unsafeReview")
        .filter(|config| !config.is_null())
        .map_or_else(LspConfig::default, parse_unsafe_review_config)
}

fn parse_unsafe_review_config(config: &Value) -> LspConfig {
    let mut cfg = LspConfig::default();
    if !config.is_object() {
        cfg.warnings.push(
            "unsafe-review configuration `unsafeReview` must be an object; using the defaults."
                .to_string(),
        );
        return cfg;
    }
    // Reads one field; an absent or null value keeps the default silently, and
    // any other value `parse` rejects keeps it with a warning.
    fn field<T>(
        config: &Value,
        warnings: &mut Vec<String>,
        name: &str,
        expected: &str,
        parse: impl FnOnce(&Value) -> Option<T>,
    ) -> Option<T> {
        let value = config.get(name).filter(|value| !value.is_null())?;
        let parsed = parse(value);
        if parsed.is_none() {
            warnings.push(format!(
                "unsafe-review configuration `{name}` must be {expected}, but is `{value}`; \
                 using the default."
            ));
        }
        parsed
    }
    let warnings = &mut cfg.warnings;
    if let Some(mode) = field(config, warnings, "mode", "\"repo\" or \"diff\"", |value| {
        value
            .as_str()
            .filter(|mode| matches!(*mode, "repo" | "diff"))
            .map(ToOwned::to_owned)
    }) {
        cfg.mode = mode;
    }
    // A blank base would make Git compare HEAD with itself.
    cfg.base = field(config, warnings, "base", "a non-empty string", |value| {
        value
            .as_str()
            .filter(|base| !base.trim().is_empty())
            .map(ToOwned::to_owned)
    });
    cfg.max_cards = field(
        config,
        warnings,
        "maxCards",
        "a non-negative integer",
        |value| value.as_u64().and_then(|raw| usize::try_from(raw).ok()),
    );
    if let Some(refresh_on_initialize) = field(
        config,
        warnings,
        "refreshOnInitialize",
        "a boolean",
        Value::as_bool,
    ) {
        cfg.refresh_on_initialize = refresh_on_initialize;
    }
    if let Some(refresh_on_open) = field(
        config,
        warnings,
        "refreshOnOpen",
        "a boolean",
        Value::as_bool,
    ) {
        cfg.refresh_on_open = refresh_on_open;
    }
    if let Some(refresh_on_save) = field(
        config,
        warnings,
        "refreshOnSave",
        "a boolean",
        Value::as_bool,
    ) {
        cfg.refresh_on_save = refresh_on_save;
    }
    cfg
}

pub(super) fn should_refresh_on_change(_cfg: &LspConfig) -> bool {
    false
}
