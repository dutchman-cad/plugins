pub mod panel {
    wasmtime::component::bindgen!({
        path: "../wit", world: "panel-plugin",
        imports: { default: async }, exports: { default: async },
    });
}
pub mod command {
    wasmtime::component::bindgen!({
        path: "../wit", world: "command-plugin",
        imports: { default: async }, exports: { default: async },
        with: {
            "solidcraft:plugin/engine": super::panel::solidcraft::plugin::engine,
            "solidcraft:plugin/log": super::panel::solidcraft::plugin::log,
            "solidcraft:plugin/store": super::panel::solidcraft::plugin::store,
            "solidcraft:plugin/types": super::panel::solidcraft::plugin::types,
        },
    });
}
pub mod importer {
    wasmtime::component::bindgen!({
        path: "../wit", world: "importer-plugin",
        imports: { default: async }, exports: { default: async },
        with: {
            "solidcraft:plugin/log": super::panel::solidcraft::plugin::log,
            "solidcraft:plugin/types": super::panel::solidcraft::plugin::types,
        },
    });
}

/// A plugin error as a person reads it: the plugin's own text, with the kind of
/// refusal named for permission and limit errors.
pub fn plugin_error(error: panel::solidcraft::plugin::types::PluginError) -> anyhow::Error {
    use panel::solidcraft::plugin::types::PluginError as E;
    match error {
        E::Failed(text) | E::Invalid(text) => anyhow::anyhow!(text),
        E::Denied(text) => anyhow::anyhow!("Not allowed: {text}"),
        E::Limit(text) => anyhow::anyhow!("Limit reached: {text}"),
    }
}

#[cfg(test)]
mod tests {
    use super::panel::solidcraft::plugin::types::PluginError as E;

    #[test]
    fn plugin_errors_read_as_plain_text() {
        let text = |e| super::plugin_error(e).to_string();
        assert_eq!(
            text(E::Failed("Nothing was sent.".into())),
            "Nothing was sent."
        );
        assert_eq!(
            text(E::Invalid("Unknown printer.".into())),
            "Unknown printer."
        );
        assert_eq!(
            text(E::Denied("Network in a transaction".into())),
            "Not allowed: Network in a transaction"
        );
        assert_eq!(
            text(E::Limit("Request body exceeds 1 MiB".into())),
            "Limit reached: Request body exceeds 1 MiB"
        );
    }
}
