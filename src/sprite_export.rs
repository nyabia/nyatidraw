pub(crate) fn validate_target(directory: &std::path::Path) -> Result<(), String> {
    if directory.exists() {
        return Err("기존 파일을 보존하려면 새 스프라이트 시트 폴더 이름을 선택해주세요.".into());
    }
    Ok(())
}
