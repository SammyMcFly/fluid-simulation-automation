use itertools::Itertools;
use serde::Deserialize;
use std::collections::HashMap;

/// Configuration of one measurement series (see README.md for a documented
/// example).
#[derive(Debug, Deserialize)]
pub struct MeasurementConfig {
    pub general: General,
    pub operation: Operation,
    /// The parameter series to sweep: a table of parameter keys, each
    /// mapped to the list of values that should be measured. Nested
    /// tables are flattened into dotted keys: `[parameters.procedures]
    /// pressure_lcp_solver = [...]` sweeps the key
    /// `procedures.pressure_lcp_solver` of the solver parameter file.
    pub parameters: toml::Value,
}

#[derive(Debug, Deserialize)]
pub struct General {
    pub executable: String,
    /// Path to the solver parameter file that is patched for each
    /// combination.
    pub config_file: String,
    /// Path to the scene file, passed to the solver via `--scene`.
    pub scene_file: String,
    pub state_file: String,
    pub measurement_destination_file_path: String,
    pub start_time: f64,
    pub finish_time: f64,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", content = "parameters")]
pub enum Operation {
    /// Pair the parameter series element-wise: the i-th measument uses the
    /// i-th entry of every list (all lists must have the same length).
    Zip,
    /// Measure the cartesian product of all parameter series.
    Cartesian,
}

impl MeasurementConfig {
    pub fn parse_from_file(file_path: &str) -> Result<Self, Box<dyn std::error::Error>> {
        // Read file into a string
        let content_string = match std::fs::read_to_string(file_path) {
            Ok(content) => content,
            Err(e) => panic!("Could not read measurement file: {}", e),
        };
        // Parse
        let measurement_config: Self = toml::from_str(&content_string)?;
        Ok(measurement_config)
    }

    /// The parameter series of the measurement file as `(dotted key, list
    /// of values)` pairs. The toml crate stores tables in lexicographic
    /// key order, so the order of the pairs is deterministic.
    fn parameter_series(&self) -> Result<Vec<(String, Vec<toml::Value>)>, String> {
        let mut series = Vec::new();
        flatten_parameter_series(&self.parameters, "", &mut series)?;
        if series.is_empty() {
            return Err(String::from(
                "no parameter series defined: [parameters] of the measurement file must \
                 list at least one parameter",
            ));
        }
        Ok(series)
    }

    /// The list of parameter combinations to measure.
    pub fn get_measurement_series(&self) -> Result<Vec<HashMap<String, toml::Value>>, String> {
        let series = self.parameter_series()?;
        match self.operation {
            Operation::Zip => {
                let lengths = series
                    .iter()
                    .map(|(key, values)| format!("{key}: {}", values.len()))
                    .collect::<Vec<_>>()
                    .join(", ");
                if series
                    .iter()
                    .any(|(_, values)| values.len() != series[0].1.len())
                {
                    return Err(format!(
                        "the operation 'Zip' pairs the parameter series element-wise, so \
                         all of them must have the same length (got {lengths})"
                    ));
                }
                let mut combinations = Vec::with_capacity(series[0].1.len());
                for i in 0..series[0].1.len() {
                    combinations.push(
                        series
                            .iter()
                            .map(|(key, values)| (key.clone(), values[i].clone()))
                            .collect(),
                    );
                }
                Ok(combinations)
            }
            Operation::Cartesian => {
                let keys = series
                    .iter()
                    .map(|(key, _)| key.clone())
                    .collect::<Vec<_>>();
                // Get a Vec of the value lists of each key
                let lists = series
                    .into_iter()
                    .map(|(_, values)| values)
                    .collect::<Vec<_>>();
                let mut combinations = Vec::new();
                for combination in lists.into_iter().multi_cartesian_product() {
                    combinations.push(keys.iter().cloned().zip(combination).collect());
                }
                Ok(combinations)
            }
        }
    }
}

/// Flatten the `[parameters]` section of the measurement file into
/// `(dotted key, value list)` pairs: nested tables are prefixed to their
/// keys, so `[parameters.procedures] pressure_lcp_solver = [...]` becomes
/// the key `procedures.pressure_lcp_solver`.
fn flatten_parameter_series(
    section: &toml::Value,
    prefix: &str,
    series: &mut Vec<(String, Vec<toml::Value>)>,
) -> Result<(), String> {
    let section_name = if prefix.is_empty() {
        String::from("[parameters]")
    } else {
        format!("'{prefix}'")
    };
    let Some(table) = section.as_table() else {
        return Err(format!(
            "{section_name} of the measurement file must be a table of parameter \
             lists, not a plain value"
        ));
    };
    for (key, value) in table {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{}.{}", prefix, key)
        };
        match value {
            toml::Value::Array(values) => {
                if values.is_empty() {
                    return Err(format!(
                        "the parameter series '{path}' of the measurement file is empty"
                    ));
                }
                series.push((path, values.clone()));
            }
            toml::Value::Table(_) => flatten_parameter_series(value, &path, series)?,
            _ => {
                return Err(format!(
                    "the parameter series '{path}' of the measurement file must be a \
                     list of values"
                ));
            }
        }
    }
    Ok(())
}
