use indexmap::IndexMap;
use serde::Serialize;

/// Deb822 control file: first paragraph, fields in original order.
#[derive(Debug, Clone, Serialize)]
pub struct Control {
    #[serde(flatten)]
    pub fields: IndexMap<String, String>,
}

impl Control {
    pub fn parse(text: &str) -> Control {
        let mut fields: IndexMap<String, String> = IndexMap::new();
        let mut cur: Option<String> = None;
        for line in text.lines() {
            if line.trim().is_empty() {
                break; // control holds a single paragraph; stop at the first blank line
            }
            if line.starts_with('#') {
                continue;
            }
            if line.starts_with(' ') || line.starts_with('\t') {
                // folded continuation line; a lone "." marks a blank line
                // (paragraph break) - keep it as a newline
                if let Some(k) = &cur {
                    if let Some(v) = fields.get_mut(k) {
                        let t = line.trim();
                        if t == "." {
                            v.push('\n');
                        } else {
                            v.push(' ');
                            v.push_str(t);
                        }
                    }
                }
                continue;
            }
            if let Some((k, rest)) = line.split_once(':') {
                let key = k.trim().to_string();
                fields.insert(key.clone(), rest.trim().to_string());
                cur = Some(key);
            }
        }
        Control { fields }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(|s| s.as_str())
    }

    pub fn get_ci(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}
