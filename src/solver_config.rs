//! Patching of the solver's parameter configuration file.
//!
//! Each measurement combination is applied to the raw parameter file
//! content by rewriting only the swept keys:
//!
//! - plain keys (`relaxation_factor`) patch into the `[parameters]` table,
//! - dotted keys (`procedures.fluid_lcp_solver`) are resolved as paths
//!   from the document root, so keys in other tables can be swept too.
//!
//! Everything else in the file (`[procedures]`, `[[parameters.fluid]]`,
//! ...) is preserved verbatim: the content is parsed as a plain TOML
//! document and serialized as a whole, so no section can be dropped
//! silently.

use std::collections::HashMap;
use std::fmt;

use toml::{Table, Value};

/// Errors that can occur while resolving or patching swept parameters in
/// the solver parameter file.
#[derive(Debug)]
pub enum PatchError {
    /// The solver parameter file is not valid TOML.
    Parse(toml::de::Error),
    /// Serializing the patched parameter file failed.
    Serialize(toml::ser::Error),
    /// An intermediate table of a swept key does not exist.
    MissingTable {
        /// The swept key that is being resolved.
        sweep_key: String,
        /// The table path that does not exist.
        path: String,
    },
    /// An intermediate path segment of a swept key is not a table.
    NotATable {
        /// The swept key that is being resolved.
        sweep_key: String,
        /// The path that is not a table.
        path: String,
    },
    /// The final key of a swept parameter does not exist in its target
    /// table.
    MissingKey {
        /// The swept key that is being resolved.
        sweep_key: String,
        /// The table that lacks the key.
        location: String,
        /// The final segment of the swept key.
        key: String,
    },
    /// Two swept keys patch the same parameter.
    Duplicate {
        /// The first swept key.
        first: String,
        /// The second swept key.
        second: String,
        /// The parameter that both keys patch.
        target: String,
    },
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(e) => {
                write!(f, "could not parse the solver parameter file as TOML: {e}")
            }
            Self::Serialize(e) => {
                write!(f, "could not serialize the patched parameter file: {e}")
            }
            Self::MissingTable { sweep_key, path } => write!(
                f,
                "while resolving the swept parameter '{sweep_key}': the solver parameter \
                 file has no table '{path}'. Plain keys (without a dot) must exist in \
                 the '[parameters]' table; a key in another table must be swept by its \
                 dotted path."
            ),
            Self::NotATable { sweep_key, path } => write!(
                f,
                "while resolving the swept parameter '{sweep_key}': '{path}' in the \
                 solver parameter file is not a table"
            ),
            Self::MissingKey {
                sweep_key,
                location,
                key,
            } => write!(
                f,
                "the swept parameter '{sweep_key}' does not match the solver parameter \
                 file: there is no '{key}' in '{location}'. Either the key under \
                 [parameters] of the measurement file is wrong, or the parameter is \
                 missing in the solver parameter file."
            ),
            Self::Duplicate {
                first,
                second,
                target,
            } => write!(
                f,
                "the swept parameters '{first}' and '{second}' both patch '{target}': \
                 sweep each parameter only once"
            ),
        }
    }
}

impl std::error::Error for PatchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Parse(e) => Some(e),
            Self::Serialize(e) => Some(e),
            _ => None,
        }
    }
}

/// Check that all swept keys can be resolved in the solver parameter file
/// content and that no two keys patch the same parameter. Nothing is
/// modified; patching is left to [`patch`].
pub fn validate(content: &str, keys: &[String]) -> Result<(), PatchError> {
    let mut root = parse(content)?;
    let mut swept: HashMap<String, String> = HashMap::new();
    for key in keys {
        let (_, canonical_target) = resolve_mut(&mut root, key)?;
        if let Some(first) = swept.get(&canonical_target) {
            return Err(PatchError::Duplicate {
                first: first.clone(),
                second: key.clone(),
                target: canonical_target,
            });
        }
        swept.insert(canonical_target, key.clone());
    }
    Ok(())
}

/// Apply one parameter combination to the solver parameter file content and
/// return the patched content. Only the swept keys change, everything else
/// is preserved.
///
/// Keys missing from the parameter file are rejected: a combination must
/// override existing parameters, it must not introduce new ones (that
/// would hide typos in the measurement file).
pub fn patch(content: &str, combination: &HashMap<String, Value>) -> Result<String, PatchError> {
    let mut root = parse(content)?;
    for (sweep_key, value) in combination {
        let (table, _) = resolve_mut(&mut root, sweep_key)?;
        let final_key = final_segment(sweep_key).to_string();
        table.insert(final_key, value.clone());
    }
    toml::to_string_pretty(&root).map_err(PatchError::Serialize)
}

/// Parse the parameter file content as a plain TOML document.
fn parse(content: &str) -> Result<Value, PatchError> {
    toml::from_str(content).map_err(PatchError::Parse)
}

/// Resolve the table that holds the final segment of `sweep_key` and the
/// canonical path of the patched parameter.
///
/// Plain keys are shorthand for the `[parameters]` table, dotted keys are
/// paths from the document root.
fn resolve_mut<'a>(
    root: &'a mut Value,
    sweep_key: &str,
) -> Result<(&'a mut Table, String), PatchError> {
    let segments: Vec<String> = if sweep_key.contains('.') {
        sweep_key.split('.').map(str::to_string).collect()
    } else {
        vec!["parameters".to_string(), sweep_key.to_string()]
    };
    let final_key = final_segment(sweep_key).to_string();

    let mut current = root;
    let mut location = String::new();
    for segment in &segments[..segments.len() - 1] {
        if !location.is_empty() {
            location.push('.');
        }
        location.push_str(segment);
        current = match current.as_table_mut().and_then(|t| t.get_mut(segment)) {
            Some(next) => next,
            None => {
                return Err(PatchError::MissingTable {
                    sweep_key: sweep_key.to_string(),
                    path: location,
                })
            }
        };
    }
    let Some(table) = current.as_table_mut() else {
        return Err(PatchError::NotATable {
            sweep_key: sweep_key.to_string(),
            path: location,
        });
    };
    if !table.contains_key(&final_key) {
        return Err(PatchError::MissingKey {
            sweep_key: sweep_key.to_string(),
            location,
            key: final_key,
        });
    }
    let canonical_target = segments.join(".");
    Ok((table, canonical_target))
}

/// The segment of a swept key that names the patched parameter.
fn final_segment(sweep_key: &str) -> &str {
    sweep_key.rsplit('.').next().unwrap_or(sweep_key)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARAMS: &str = r#"
[procedures]
fluid_lcp_solver = "NncgClamp"
contact_ncp_solver = "NncgClamp"

[parameters]
stiffness = 15000000.0
relaxation_factor = 0.5

[[parameters.fluid]]
id = 0
rest_density = 900.0
"#;

    fn combination(entries: &[(&str, Value)]) -> HashMap<String, Value> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect()
    }

    /// Look up a `a.b.c`-separated path in a reloaded TOML document.
    fn get<'a>(root: &'a Value, path: &str) -> &'a Value {
        let mut current = root;
        for segment in path.split('.') {
            current = current
                .as_table()
                .and_then(|table| table.get(segment))
                .unwrap_or_else(|| panic!("no '{segment}' while looking up '{path}'"));
        }
        current
    }

    fn reload(patched: &str) -> Value {
        toml::from_str(patched).unwrap()
    }

    #[test]
    fn plain_key_patches_the_parameters_table() {
        let patched = patch(
            PARAMS,
            &combination(&[("relaxation_factor", Value::Float(0.3))]),
        )
        .unwrap();
        let reloaded = reload(&patched);
        assert_eq!(
            get(&reloaded, "parameters.relaxation_factor").as_float(),
            Some(0.3)
        );
        // untouched entries survive
        assert_eq!(
            get(&reloaded, "parameters.stiffness").as_float(),
            Some(15000000.0)
        );
    }

    #[test]
    fn dotted_key_patches_other_tables() {
        let patched = patch(
            PARAMS,
            &combination(&[(
                "procedures.fluid_lcp_solver",
                Value::from("ProjectedJacobi"),
            )]),
        )
        .unwrap();
        let reloaded = reload(&patched);
        assert_eq!(
            get(&reloaded, "procedures.fluid_lcp_solver").as_str(),
            Some("ProjectedJacobi")
        );
        // siblings stay untouched
        assert_eq!(
            get(&reloaded, "procedures.contact_ncp_solver").as_str(),
            Some("NncgClamp")
        );
    }

    #[test]
    fn all_sections_survive_the_round_trip() {
        let patched = patch(PARAMS, &combination(&[("stiffness", Value::Float(1.0))])).unwrap();
        let reloaded = reload(&patched);
        assert_eq!(
            get(&reloaded, "procedures.contact_ncp_solver").as_str(),
            Some("NncgClamp")
        );
        let fluid = get(&reloaded, "parameters.fluid").as_array().unwrap();
        assert_eq!(fluid.len(), 1);
        assert_eq!(get(&fluid[0], "rest_density").as_float(), Some(900.0));
    }

    #[test]
    fn missing_plain_key_is_rejected() {
        let error = validate(PARAMS, &["unknown_parameter".to_string()]).unwrap_err();
        assert!(matches!(error, PatchError::MissingKey { .. }));
    }

    #[test]
    fn missing_dotted_key_is_rejected() {
        let error = validate(PARAMS, &["procedures.unknown_solver".to_string()]).unwrap_err();
        assert!(matches!(error, PatchError::MissingKey { .. }));
    }

    #[test]
    fn missing_intermediate_table_is_rejected() {
        let error = validate(PARAMS, &["unknown_table.some_key".to_string()]).unwrap_err();
        assert!(matches!(error, PatchError::MissingTable { .. }));
    }

    #[test]
    fn sweeping_one_parameter_twice_is_rejected() {
        let error = validate(
            PARAMS,
            &[
                "relaxation_factor".to_string(),
                "parameters.relaxation_factor".to_string(),
            ],
        )
        .unwrap_err();
        assert!(matches!(error, PatchError::Duplicate { .. }));
    }

    #[test]
    fn validating_known_keys_succeeds() {
        validate(
            PARAMS,
            &[
                "stiffness".to_string(),
                "procedures.contact_ncp_solver".to_string(),
            ],
        )
        .unwrap();
    }
}
