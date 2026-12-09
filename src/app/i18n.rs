use fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use std::collections::HashMap;
use unic_langid::LanguageIdentifier;

const FTL_DE: &str = include_str!("../../assets/lang/de.ftl");
const FTL_EN: &str = include_str!("../../assets/lang/en.ftl");

pub struct I18n {
    current: String,
    bundles: HashMap<String, FluentBundle<FluentResource>>,
}

impl I18n {
    pub fn new(override_code: Option<&str>) -> Self {
        let mut bundles = HashMap::new();
        for (code, src) in [("de", FTL_DE), ("en", FTL_EN)] {
            if let Some(b) = Self::build_bundle(code, src) {
                bundles.insert(code.to_string(), b);
            }
        }
        let mut me = Self {
            current: "en".to_string(),
            bundles,
        };
        let target = override_code
            .map(|s| s.to_string())
            .unwrap_or_else(Self::detect_system_code);
        me.set_lang(&target);
        me
    }

    fn build_bundle(code: &str, src: &str) -> Option<FluentBundle<FluentResource>> {
        let langid: LanguageIdentifier = code.parse().ok()?;
        let res = match FluentResource::try_new(src.to_string()) {
            Ok(r) => r,
            Err((r, errs)) => {
                eprintln!("[i18n] Fluent-Warnung in '{code}': {errs:?}");
                r
            }
        };
        let mut bundle = FluentBundle::new(vec![langid]);
        if let Err(errs) = bundle.add_resource(res) {
            eprintln!("[i18n] Konnte Ressource '{code}' nicht vollständig laden: {errs:?}");
        }
        Some(bundle)
    }

    pub fn detect_system_code() -> String {
        for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(var) {
                let norm = val.split('.').next().unwrap_or(&val).to_lowercase();
                if norm.starts_with("de") {
                    return "de".to_string();
                }
                if norm.starts_with("en") {
                    return "en".to_string();
                }
            }
        }
        "en".to_string()
    }

    pub fn available_languages(&self) -> Vec<(String, String)> {
        vec![
            ("de".to_string(), "Deutsch".to_string()),
            ("en".to_string(), "English".to_string()),
        ]
    }

    pub fn set_lang(&mut self, code: &str) {
        let short = code.split(['_', '-']).next().unwrap_or(code).to_lowercase();
        self.current = if self.bundles.contains_key(&short) {
            short
        } else {
            "en".to_string()
        };
    }

    pub fn t(&self, key: &str) -> String {
        self.tf(key, &[])
    }

    pub fn tf(&self, key: &str, args: &[(&str, FluentValue<'_>)]) -> String {
        let mut fargs = FluentArgs::new();
        for (k, v) in args {
            fargs.set(*k, v.clone());
        }
        let arg_opt = if args.is_empty() { None } else { Some(&fargs) };

        for code in [self.current.as_str(), "en", "de"] {
            if let Some(bundle) = self.bundles.get(code) {
                if let Some(msg) = bundle.get_message(key) {
                    if let Some(pattern) = msg.value() {
                        let mut errors = vec![];
                        let val = bundle.format_pattern(pattern, arg_opt, &mut errors);
                        return val.into_owned();
                    }
                }
            }
        }
        key.to_string()
    }
}