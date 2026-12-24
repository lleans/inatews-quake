//! Comparing our JSON with the contract's fixtures.

use serde_json::Value;

/// Same keys, same types, same values. Numbers compare by value, so 10 and 10.0 are equal.
pub fn assert_same_json(got: &Value, expected: &Value) {
    fn same(got: &Value, expected: &Value, path: &str) {
        match (got, expected) {
            (Value::Object(a), Value::Object(b)) => {
                let keys = |m: &serde_json::Map<String, Value>| {
                    m.keys().cloned().collect::<std::collections::BTreeSet<_>>()
                };
                assert_eq!(keys(a), keys(b), "keys at {path}");
                a.iter().for_each(|(k, v)| same(v, &b[k], &format!("{path}.{k}")));
            }
            (Value::Array(a), Value::Array(b)) => {
                assert_eq!(a.len(), b.len(), "length of {path}");
                a.iter()
                    .zip(b)
                    .enumerate()
                    .for_each(|(i, (x, y))| same(x, y, &format!("{path}[{i}]")));
            }
            (Value::Number(a), Value::Number(b)) => {
                let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
                assert!((a - b).abs() < 1e-9, "{path}: {a} is not {b}");
            }
            _ => assert_eq!(got, expected, "{path}"),
        }
    }
    same(got, expected, "$");
}
