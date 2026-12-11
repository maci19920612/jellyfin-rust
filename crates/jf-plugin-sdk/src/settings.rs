//! Checking plugin settings against the manifest's schema, and keeping secrets out of the
//! browser.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::manifest::{SettingField, SettingType};

/// Checks `input` against `fields`: applies defaults, checks types, `required`, `min`/`max`,
/// `integer` and options, and drops unknown keys. On failure returns a message per field.
pub fn validate_settings(
    fields: &[SettingField],
    input: &Value,
) -> Result<Map<String, Value>, BTreeMap<String, String>> {
    let mut out = Map::new();
    let mut errors = BTreeMap::new();
    for f in fields {
        let given = input.get(&f.key).filter(|v| !v.is_null());
        let Some(value) = given.or(f.default.as_ref()) else {
            if f.required {
                errors.insert(f.key.clone(), format!("{} is required", f.label));
            }
            continue;
        };
        match check(f, value) {
            Ok(()) => {
                out.insert(f.key.clone(), value.clone());
            }
            Err(msg) => {
                errors.insert(f.key.clone(), msg);
            }
        }
    }
    if errors.is_empty() { Ok(out) } else { Err(errors) }
}

fn check(f: &SettingField, value: &Value) -> Result<(), String> {
    let label = &f.label;
    match f.field_type {
        SettingType::Text | SettingType::Secret => {
            let s = value.as_str().ok_or_else(|| format!("{label} must be text"))?;
            if f.required && s.trim().is_empty() {
                return Err(format!("{label} is required"));
            }
        }
        SettingType::Number => {
            let n = value.as_f64().ok_or_else(|| format!("{label} must be a number"))?;
            if f.integer && n.fract() != 0.0 {
                return Err(format!("{label} must be a whole number"));
            }
            if let Some(min) = f.min
                && n < min
            {
                return Err(format!("{label} must be at least {min}"));
            }
            if let Some(max) = f.max
                && n > max
            {
                return Err(format!("{label} must be at most {max}"));
            }
        }
        SettingType::Boolean => {
            value.as_bool().ok_or_else(|| format!("{label} must be true or false"))?;
        }
        SettingType::Select => {
            let s = value.as_str().ok_or_else(|| format!("{label} must be one of the options"))?;
            if !f.options.iter().any(|o| o.value == s) {
                return Err(format!("{label} must be one of the options"));
            }
        }
        SettingType::Multiselect => {
            let items = value.as_array().ok_or_else(|| format!("{label} must be a list"))?;
            for item in items {
                let s = item.as_str().ok_or_else(|| format!("{label} must be a list of options"))?;
                if !f.options.iter().any(|o| o.value == s) {
                    return Err(format!("{label} contains an unknown option {s:?}"));
                }
            }
        }
        SettingType::List => {
            let items = value.as_array().ok_or_else(|| format!("{label} must be a list"))?;
            if items.iter().any(|i| !i.is_string()) {
                return Err(format!("{label} must be a list of text"));
            }
        }
    }
    Ok(())
}

/// `stored` with every secret replaced by `null` and a `"<key>__set"` flag telling whether it
/// has a value. This is what the server sends to the browser.
pub fn mask_secrets(fields: &[SettingField], stored: &Value) -> Value {
    let mut out = stored.as_object().cloned().unwrap_or_default();
    for f in fields.iter().filter(|f| f.field_type == SettingType::Secret) {
        let set = out.get(&f.key).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
        out.insert(f.key.clone(), Value::Null);
        out.insert(format!("{}__set", f.key), Value::Bool(set));
    }
    Value::Object(out)
}

/// The settings to save when the browser sends `incoming`: a secret that is `null` or missing
/// keeps its stored value, an empty string clears it. The `__set` flags are dropped.
pub fn merge_secrets(fields: &[SettingField], stored: &Value, incoming: &Value) -> Value {
    let mut out = incoming.as_object().cloned().unwrap_or_default();
    for f in fields.iter().filter(|f| f.field_type == SettingType::Secret) {
        out.remove(&format!("{}__set", f.key));
        let untouched = out.get(&f.key).is_none_or(Value::is_null);
        if untouched {
            match stored.get(&f.key).filter(|v| !v.is_null()) {
                Some(old) => {
                    out.insert(f.key.clone(), old.clone());
                }
                None => {
                    out.remove(&f.key);
                }
            }
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{SelectOption, SettingField, SettingType};
    use serde_json::json;

    fn field(key: &str, t: SettingType) -> SettingField {
        SettingField { key: key.into(), label: key.into(), field_type: t, ..Default::default() }
    }

    fn fields() -> Vec<SettingField> {
        let mut n = field("n", SettingType::Number);
        n.min = Some(1.0);
        n.default = Some(json!(1));
        n.integer = true;
        let mut b = field("b", SettingType::Boolean);
        b.default = Some(json!(true));
        let mut s = field("s", SettingType::Select);
        s.options = vec![
            SelectOption { value: "a".into(), label: "A".into() },
            SelectOption { value: "b".into(), label: "B".into() },
        ];
        let l = field("l", SettingType::List);
        vec![n, b, s, l]
    }

    #[test]
    fn defaults_are_applied_and_types_checked() {
        let err = validate_settings(&fields(), &json!({"n": 0, "s": "c"})).unwrap_err();
        assert!(err.contains_key("n"), "{err:?}");
        assert!(err.contains_key("s"), "{err:?}");
        let ok = validate_settings(&fields(), &json!({})).unwrap();
        assert_eq!(ok.get("n"), Some(&json!(1)));
        assert_eq!(ok.get("b"), Some(&json!(true)));
        assert!(!ok.contains_key("s"));
    }

    #[test]
    fn integer_and_list_types_are_checked() {
        let err = validate_settings(&fields(), &json!({"n": 1.5, "l": "x"})).unwrap_err();
        assert!(err.contains_key("n"));
        assert!(err.contains_key("l"));
        let ok = validate_settings(&fields(), &json!({"l": ["en", "de"], "zzz": 1})).unwrap();
        assert_eq!(ok.get("l"), Some(&json!(["en", "de"])));
        assert!(!ok.contains_key("zzz"), "unknown keys are dropped");
    }

    #[test]
    fn required_secret_must_be_present() {
        let mut key = field("apiKey", SettingType::Secret);
        key.required = true;
        let err = validate_settings(&[key.clone()], &json!({})).unwrap_err();
        assert!(err.contains_key("apiKey"));
        let err = validate_settings(&[key.clone()], &json!({"apiKey": ""})).unwrap_err();
        assert!(err.contains_key("apiKey"));
        assert!(validate_settings(&[key], &json!({"apiKey": "k"})).is_ok());
    }

    #[test]
    fn untouched_secret_keeps_old_value() {
        let fields = vec![field("apiKey", SettingType::Secret), field("n", SettingType::Number)];
        let stored = json!({"apiKey": "k1", "n": 2});
        let merged = merge_secrets(&fields, &stored, &json!({"apiKey": null, "apiKey__set": true, "n": 3}));
        assert_eq!(merged, json!({"apiKey": "k1", "n": 3}));
        let merged = merge_secrets(&fields, &stored, &json!({"n": 3}));
        assert_eq!(merged["apiKey"], "k1");
        let merged = merge_secrets(&fields, &stored, &json!({"apiKey": ""}));
        assert_eq!(merged["apiKey"], "");
        let merged = merge_secrets(&fields, &stored, &json!({"apiKey": "k2"}));
        assert_eq!(merged["apiKey"], "k2");
    }

    #[test]
    fn mask_secrets_hides_values() {
        let fields = vec![
            field("apiKey", SettingType::Secret),
            field("pin", SettingType::Secret),
            field("n", SettingType::Number),
        ];
        let masked = mask_secrets(&fields, &json!({"apiKey": "k1", "n": 2}));
        assert_eq!(
            masked,
            json!({"apiKey": null, "apiKey__set": true, "pin": null, "pin__set": false, "n": 2})
        );
    }
}
