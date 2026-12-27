//! API keys in Windows Credential Manager (`Freefall/OPENAI_API_KEY`), never in
//! files, logs or arguments. `account` is the environment variable name.

pub fn get(_account: &str) -> Result<Option<String>, String> {
    Ok(None)
}
pub fn set(_account: &str, _key: &str) -> Result<(), String> {
    Err("not built yet".into())
}
pub fn delete(_account: &str) -> Result<(), String> {
    Ok(())
}
