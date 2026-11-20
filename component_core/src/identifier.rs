//! Native Identifier parsing rules (including an empty/default namespace/path).
use crate::Error;
pub fn canonical(value: &str) -> Result<String, Error> {
    let (namespace, path) = value.split_once(':').unwrap_or(("minecraft", value));
    let namespace = if namespace.is_empty() {
        "minecraft"
    } else {
        namespace
    };
    if !namespace
        .bytes()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.-".contains(&c))
        || !path
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_./-".contains(&c))
    {
        return Err(Error::Invalid);
    }
    Ok(format!("{namespace}:{path}"))
}
