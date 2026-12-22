# ADR 0071 · 단일 실행 파일과 내장 웹 편집기

[ADR-0069](ADR-0069-outlink.md)의 빌드와 CLI 구성을 대체한다.

## 실행과 설치

저장소 루트 패키지가 `nyatidraw` 실행 파일 하나를 만든다. 실행 인자가 없거나 파일 경로라면 편집기를 연다. `src/cli`가 인식한 명령은 창과 단일 인스턴스 처리 전에 실행한다. 명령과 GUI가 프로젝트 접근·내보내기·Outlink 저장 규칙을 공유한다. 진단용 예제는 설치하지 않는다.

`cargo install --locked --path .`은 빌드 시점의 웹 편집기를 포함한다. `web/editor`가 공용 GPUI 화면을, `crates/web-host`가 브라우저 입출력을, `web/worker`가 백그라운드 저장을 맡는다. `web/bundle`은 설치를 실행한 Cargo와 같은 Rust stable, `wasm32-unknown-unknown` 타깃, Clang으로 두 모듈을 별도 출력 경로에 만든다. 설치 기기에는 웹 서버나 Rust가 따로 필요 없다.

`rust-toolchain.toml`은 모든 플랫폼에서 최신 stable을 따르고 라이브러리 버전은 `Cargo.lock`으로 고정한다. [GPUI Kit 1.1.0](ADR-0073-stable-dependencies.md)에서 `gpui-pre`, `x11`, `component`, `assets`를 선택한다. `web-threads`는 비활성화해 불안정한 원자 연산에 의존하는 `wasm_thread`를 제외한다. 별도의 저장 Worker는 계속 실행한다.

정적 사이트와 내장 파일은 같은 조립 코드를 쓴다. `wasm-bindgen-cli-support 0.2.130`은 Rust 바인딩과 버전을 맞춘다. `sha2 0.11.3`는 자산 이름에 사용할 해시를 계산하고 `serde_json 1.0.157`은 Worker 목록을 읽는다. `tempfile 3.27.0`은 임시 조립 경로를 분리한다. 첫 빌드 비용을 감수해 Outlink가 빠진 실행 파일의 설치를 막는다. CI에서는 검증한 번들을 `NYATIDRAW_WEB_BUNDLE`로 전달해 중복 빌드를 피한다. 명시한 경로에서 참조 파일이 빠지거나 Worker 목록과 모듈 내용이 맞지 않으면 빌드를 중단한다.

## 포트

첫 실행은 TCP 29470을 사용한다. 방화벽 규칙을 예측할 수 있도록 충돌 시 다른 포트를 임의로 고르지 않는다. 대기 중 새 포트를 열고 기존 세션을 잠근 뒤 접속자가 없을 때만 교체한다. 교체에 성공한 데스크톱 설정을 사용자별로 보존한다. 터미널의 `--port`는 해당 실행에만 적용한다.

[사용법과 인증서 신뢰](../../site-docs/src/content/docs/guide/save.md) · [설치와 Outlink 검증](../measurements/web-integration.md#단일-실행-파일의-outlink-검증)
