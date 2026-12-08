//! Remote names become local file names: refuse anything that could escape the destination.

use crate::error::GuardError;

/// A remote entry name made safe as one local path component.
/// Rejects "", ".", ".." and names containing '/' or '\0'. Replaces control characters with '_'.
pub fn safe_component(name: &str) -> Result<String, GuardError> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return Err(GuardError::UnsafeName(name.into()));
    }
    Ok(name.chars().map(|c| if c.is_control() { '_' } else { c }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_component_rules() {
        for bad in ["../x", "..", ".", "", "a/b", "a\0b"] {
            assert!(safe_component(bad).is_err(), "{bad:?} should be refused");
        }
        assert_eq!(safe_component("Arrival (2016).mkv").unwrap(), "Arrival (2016).mkv");
        assert_eq!(safe_component("a\nb\tc").unwrap(), "a_b_c");
    }
}
