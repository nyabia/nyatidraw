pub(crate) fn validate_target(path: &std::path::Path) -> Result<(), String> {
    if !path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
    {
        return Err(".png 확장자의 새 파일 이름을 선택해주세요.".into());
    }
    if path.exists() || path.with_extension("ntdr").exists() {
        return Err("원본과 기존 파일을 보존하려면 다른 PNG 이름을 선택해주세요.".into());
    }
    Ok(())
}
