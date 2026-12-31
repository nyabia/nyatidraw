# ADR 0073 · 데스크톱과 웹의 의존성 및 NTDR 호환성

> [후속 결정 0079](ADR-0079-linux-gpui-canvas.md)에서 Linux의 GPUI 기능 선택과 자식 창 표시 방식을 변경했다.

> [iPad 개발 빌드](../../ios/README.md)는 기존 잠금 파일에서 `gpui_platform 0.3.0`, `objc2 0.6.5`와 `objc2-{core-foundation,foundation,quartz-core,ui-kit} 0.3.2`를 직접 사용한다. iOS 빌드에서만 `gpui 0.3.0`, `gpui-macros 0.3.0`, `gpui-pre-macros 0.3.16`, `gpui_platform_ios 0.3.0`, `wgpu-hal 31.0.1`의 소스를 교체한다. 공통 의존성 그래프와 원본 체크섬을 보존한다.

도구 체인은 [ADR-0071](ADR-0071-one-executable.md)대로 최신 Rust stable을 따른다. 소스에서 설치할 때와 CI에서 같은 버전을 사용하도록 직접 의존성은 매니페스트에, 전체 그래프는 `Cargo.lock`과 `site-docs/package-lock.json`에 고정한다. 아래는 이번 변경의 기준 버전이다.

## 데스크톱과 웹

두 편집기가 GPUI Kit 1.1.0과 wgpu 31.0.1을 공유한다. Kit의 `gpui-pre` 기능은 이 버전에서 GPUI 0.3.0을 선택한다. 창 생성은 비동기로 완료되므로 창을 연 뒤에만 입력과 캔버스를 연결한다. GPU 제출이나 읽기 매핑이 실패하면 그 결과를 그림의 픽셀로 확정하지 않는다.

| 영역 | 버전 |
| --- | --- |
| GPU 대기와 이미지 입출력 | pollster 1.0.3, image 0.25.10, image-webp 0.2.5, png 0.18.1 |
| 플랫폼과 설치 | windows 0.101.0, Velopack SDK와 vpk 1.2.161, objc2 0.6.5, x11rb 0.14.0, libc 0.2.192, rfd 0.18.0 |
| 웹 바인딩 | wasm-bindgen과 wasm-bindgen-cli-support 0.2.130, wasm-bindgen-futures 0.4.80, js-sys와 web-sys 0.3.107 |
| 번들과 데이터 | serde_json 1.0.157, sha2 0.11.3, base64 0.23.1, blake3 1.8.9, zstd 0.14.5 |
| Outlink | rcgen 0.14.12, rustls 0.23.49의 AWS-LC 공급자, qrcode 0.15.0 |
| 저장소 비교 예제 | rusqlite 0.44.0 |

크기가 달라진 표면은 설정을 갱신하고, 유실된 표면은 새로 생성한다. Linux와 macOS에서는 렌더 스레드가 기존 표면을 놓은 뒤 UI 스레드가 자식 창 또는 레이어를 교체한다. 복구를 기다리는 동안에도 렌더 스레드에서 저장과 종료 요청을 처리한다.

### Windows 업데이트 도구의 제약

[Velopack 1.2.161](https://github.com/velopack/velopack/blob/1.2.161/Cargo.toml#L41)은 `zip 8.6`과 `deflate`를 사용한다. 업데이트 전부터 잠금 파일에 있던 `zip 8.6.0`에 대해 RustSec 권고가 남는다. [RUSTSEC-2026-0548](https://rustsec.org/advisories/RUSTSEC-2026-0548.html)의 수정 버전은 9.0.5 이상이다. 다음 SDK 갱신 때 `zip`의 버전 제약과 압축 해제 경로를 확인하고 `cargo deny --locked check advisories`를 다시 실행한다. 권고를 무시 목록에 추가하지 않는다.

## 기존 그림 열기

[저장 형식](../project-format.md)의 테이블과 레코드는 그대로 둔다. redb 5.0.1에서 인코딩이 바뀐 일부 `Option` 타입은 NTDR 테이블의 키나 값에 쓰지 않는다. [구형 알파 변환기](ADR-0049-redb4-alpha-upgrade.md)에만 redb 2.6.4를 남긴다. 웹에서는 이 기능을 켜지 않는다.

파일 소유자는 데이터베이스를 닫고 다시 열어도 파일 전체의 배타 잠금을 유지한다. 읽기 전용 검증은 공유 잠금을 먼저 시도한다. Windows에서 다른 창이 편집 중일 때 redb의 내부 잠금을 기다리지 않고 즉시 사용 중으로 응답하기 위해서다. Linux와 macOS에서는 구버전이 쓰는 `flock`과 redb 5의 OFD 범위 잠금을 모두 확보한다. 호환성은 이전 편집기에서 저장한 복사본을 새 프로세스로 읽고 내보낸 RGBA를 비교하고, 다른 작성자의 동시 접근이 거부되는지 확인한다.

## 문서

[Starlight 문서](ADR-0065-starlight-docs-and-composer-userscript.md)는 Node 22.23.4 이상에서 Astro 7.5.3, Starlight 0.43.4, @astrojs/markdown-remark 7.4.0, esbuild 0.28.2로 빌드한다. SVG 최적화 의존성 중 svgo 4.1.0 아래에서만 css-what 8.1.0을 사용한다. svgo가 수정 버전을 직접 허용하면 override를 제거하고 검색 인덱스와 문서 빌드를 다시 검사한다.
