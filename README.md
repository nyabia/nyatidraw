# NyatiDraw

NyatiDraw는 게임을 만드는 도중 Godot 프로젝트의 PNG를 열어 러프를 그리고 바로 작업으로
돌아가기 위한 Windows 우선 래스터 편집기입니다. 편집할 레이어와 복구 기록은 `.ntdr`에,
게임에 쓸 그림은 바로 옆 PNG에 보관합니다. PNG 내보내기 실패가 저장된 프로젝트를 되돌리지는 않습니다.

0.1.41부터 그리는 동안에도 OS의 마우스 위치와 가속을 그대로 따릅니다. 새 설정의 **손떨림 보정 1**은 입력점을 지나며 곡선으로 잇습니다. 0은 직선으로 잇고, 값을 높이면 여러 입력점을 참고해 흔들림을 줄입니다.
기존에 지정한 0은 유지합니다. [입력과 보정 사용법](site-docs/src/content/docs/guide/input.md#손떨림-보정)과 [장치별 동작](docs/platform-support.md#그리기-입력)을 참고하세요.

Windows x64 설치판의 최신 버전은
[Releases](https://github.com/nyabia/nyatidraw/releases)에서 확인할 수 있습니다.
[홈페이지](https://nyabia.github.io/nyatidraw/)에서 설치 파일을 받을 수 있습니다.
별도의 [웹 실험판](https://nyabia.github.io/nyatidraw/draw/)도 제공합니다.
기본 래스터 프레임 애니메이션을 지원합니다.
Linux x64와 macOS Apple Silicon은 실험용 압축 파일을 제공합니다. Windows가 주 검증 대상입니다. Linux 배포 파일은 glibc 2.39 이상이 필요합니다. 이전 환경에서는 아래 안내에 따라 소스에서 빌드하세요.

세부 도구에서 획 모양을 보고 붓을 고릅니다. 새 그림에 쓸 설정이 없으면 10px 잉크 펜으로 시작합니다. 펜·브러시·지우개는 최대 2000px, 연필은 200px까지 조절할 수 있습니다. 크기 빠른 선택은 도구 속성과 캔버스 사이에 있으며 패널 크기에 맞춰 여러 열이나 가로 한 줄로 바뀝니다.

**세부 도구 → 전체 보기**에서 붓을 고르고 [마우스로 획 끝을 가늘게](site-docs/src/content/docs/guide/input.md#마우스로-끝이-가는-선-그리기) 그릴 수 있습니다. 천천히 멈춘 선과 빠르게 뺀 선의 차이를 주려면 **도구 속성 → 가늘게 → 끝 → 속도 반영**을 켜세요. 이 옵션을 사용한 `.ntdr` 파일은 0.1.46 이상에서 여세요.

0.1.44부터 데스크톱에서는 `nyatidraw mcp sketch.ntdr --show`로 편집 창을 MCP 클라이언트에 연결할 수 있습니다. 먼저 [읽기 전용 연결과 편집 권한](site-docs/src/content/docs/guide/mcp.md)을 확인하세요. AI가 수행한 편집은 히스토리에 표시합니다.

0.1.44부터 `B+3`으로 브러시를 골라 **기본 · 질감 · 무늬**를 바꿀 수 있습니다. **기본 원형**은 경도 50%로 시작하며 [경도와 합성 모드](site-docs/src/content/docs/guide/input.md#붓의-경도와-합성-모드)를 프리셋에 저장할 수 있습니다. [붓끝과 도장](site-docs/src/content/docs/guide/input.md#붓끝과-도장)에서 혼색, 종이 결, 풀숲, 직접 만든 도장을 사용하는 방법을 확인하세요. 새 붓끝으로 편집한 파일은 같은 버전 이상의 편집기에서 여세요.

`G`는 이동·변형, `R`은 선택, `B`는 연필·펜·브러시·문지르기, `F`는 채우기·그라데이션을 순환합니다. `Shift`를 함께 누르면 역순입니다. 그룹 키를 누른 채 숫자를 누르면 도구를 바로 고릅니다. 예를 들어 `R+2`는 올가미, `B+4`는 문지르기입니다. 변형·붙여넣기·보정 중에는 `Esc`와 `Enter`로 적용하고 `Z`로 미리보기만 버립니다. [도구와 편집 단축키](site-docs/src/content/docs/guide/start.md#도구-단축키)를 참고하세요.

> **파일 호환성** · 0.1.38 이하에서도 작업을 이어가야 한다면 먼저 `.ntdr`을 복사하세요.
> 0.1.39 이상에서 이전 그림에 새 획을 그리면 데스크톱 자동 저장으로도
> [파일 형식](docs/project-format.md)이 바뀔 수 있어 구버전에서 열리지 않을 수 있습니다.

## 설치와 기본 사용

[Releases](https://github.com/nyabia/nyatidraw/releases)의 최신 버전에서
`NyatiDraw-win-Setup.exe`를 실행합니다. 사용자 계정에 설치되며,
시작 메뉴의 **NyatiDraw**로 실행합니다. 현재 Windows 게시자 서명은 없습니다.

- 파일 없이 열면 최근에 사용한 그림을 이어 엽니다. 최근 그림이 없으면 로컬 Sketchbook에서 시작합니다.
- **새 그림**은 파일 이름·경로를 정하지 않고 시작합니다. **열기**는 PNG 또는 `.ntdr`를 엽니다.
- **저장**은 프로젝트를 저장하고 같은 이름의 PNG를 옆에 내보냅니다.
  PNG 옆에 `.ntdr`가 있으면 이후 열기에서 편집 가능한 프로젝트를 우선합니다.
- 새 그림을 만들거나 다른 그림을 열면 기존 그림은 원래 창에 남습니다. 같은 그림은 한 창에서만 편집할 수 있습니다. `player.png`와 옆의 `player.ntdr`은 같은 그림입니다.
- 새 버전을 받으면 오른쪽 위 **저장 후 업데이트 및 재시작**으로 적용하고 현재 그림을 다시 엽니다.
  다운로드 실패 시 기존 앱은 계속 사용할 수 있습니다.

상단의 색상 보정과 필터에서 레벨, 그라디언트 맵, 가우시안 블러, 픽셀 외곽선 등 14가지 효과를 미리 볼 수 있습니다. [색상 보정과 필터](site-docs/src/content/docs/guide/start.md#색상-보정과-필터)에서 선택 영역에 적용하는 방법과 미리보기 조작을 확인하세요.

[0.1.46 변경 기록](docs/releases/0.1.46.md)에서 붓 모양과 질감, 획 속도, 자동 저장과 [iPad용 개발 빌드](ios/README.md)를 확인할 수 있습니다. 이전 변경 사항은 [버전별 기록](docs/releases/)에 있습니다.

애니메이션의 레이어와 프레임을 한 타임라인에서 선택해 편집합니다. [레이어별 애니메이션 사용법](site-docs/src/content/docs/guide/start.md#레이어별-애니메이션)

## 현재 구현 범위

- Windows와 웹이 함께 쓰는 Longbridge GPUI Kit 편집 UI
- Win32 정밀 입력·DirectComposition 캔버스와 브라우저 Pointer Events·WebGPU 캔버스
- Windows pointer/pen 입력과 WGPU live ink
- 무한 작업공간 좌표와 출력 페이지 crop
- sparse signed tiles, raster layer/group, undo/history
- `.ntdr` 저장·재실행·복구 ([저장 형식](docs/project-format.md))
- 같은 폴더의 PNG 가져오기·내보내기와 `.ntdr`별 쓰기 잠금
- 사용자별 Windows 설치 및 `.ntdr`/PNG Open With 등록

검증된 범위와 아직 미검증인 하드웨어·플랫폼 증거는
[문서 안내](docs/README.md)와 [플랫폼 지원표](docs/platform-support.md)에 구분해 기록합니다.

## 웹 실험판

[브라우저에서 그려보기](https://nyabia.github.io/nyatidraw/draw/) — WebGPU, IndexedDB,
Web Locks를 지원하는 최신 브라우저가 필요합니다. 데스크톱 브라우저 중심의 제한된 실험판입니다.

- 웹판은 연필·펜·브러시·지우개와 문지르기·흐리기, 레이어 마스크 모두 WebGPU로 칠합니다. 획을 마치면 바뀐 영역의 타일을 읽어 한 번의 편집으로 기록합니다. 최대 128단계까지 되돌릴 수 있습니다.
- 브라우저가 허용하면 편집기와 저장 Worker의 WASM을 각각 보관하고 같은 버전을 다시 열 때 재사용합니다. 사이트 데이터를 지우거나 연동 사이트가 바뀌면 다시 받을 수 있습니다.
- PNG 가져오기/내보내기, 현재 작업의 브라우저 복구 저장, 데스크톱과 같은 `.ntdr` 파일 저장/열기.
- 최근 프로젝트 연동을 지원하는 NyatiLake로 그림을 첨부하면 같은 브라우저에서 최근 작업을 최대 두 개까지 다시 편집할 수 있습니다. [보관과 복구](site-docs/src/content/docs/guide/save.md)
- 단독 웹판은 그림을 서버로 업로드하지 않습니다. 연동 사이트에서 **완료**를 누르면 첨부용 이미지를 사이트에 전달합니다. 중요한 작업은 별도 파일로 내려받으세요.
- 데스크톱과 모든 기능·동일한 드로잉 성능을 보장하는 버전은 아닙니다. 자원 한도를 넘는 파일은 열지 않습니다.

구조·제한·실행 방법과 실제 검증 범위는 [웹 지원 문서](docs/web-support.md)에 있습니다.

호출 페이지에 PNG(기본) 또는 무손실 WebP를 돌려주는 새 창/탭과 iframe 연동은 [웹 임베딩 문서](docs/web-embedding.md)를
참고하세요. SDK와 정적 예제는 `web-integration/`에 있으며 웹 빌드의 `integration/`에 포함됩니다.
일반 웹판의 복구 그림과 연동 세션은 분리됩니다. 현재 작업 트리의 구현·검증 상태와 공개 배포 상태는 별개입니다.

## 개발

데스크톱과 웹은 같은 GPUI 편집기를 사용합니다. 저장소 루트의 `nyatidraw` 실행 파일 하나로 편집기와 터미널 명령을 실행합니다. Windows에서는 Visual Studio C++ 빌드 도구가 필요합니다.

소스에서 설치할 때는 Rustup과 WebAssembly를 지원하는 LLVM Clang을 준비하세요. Windows, Linux, macOS와 웹 모두 최신 Rust stable을 사용합니다. 아래 명령은 Outlink에 필요한 웹 편집기와 저장 Worker까지 빌드해 실행 파일에 넣습니다.

```sh
rustup toolchain install stable --target wasm32-unknown-unknown
cargo +stable install --locked --path .
nyatidraw
nyatidraw --help
nyatidraw validate sketch.ntdr
```

설치 없이 실행하려면 `cargo run --locked`, 명령을 확인하려면 `cargo run --locked -- --help`를 사용하세요. `cargo test --workspace --locked`로 전체 검사를 실행합니다. 웹 번들을 한 번 만들어 여러 번 사용할 때는 `NYATIDRAW_WEB_BUNDLE`에 완성된 `public` 디렉터리의 절대 경로를 지정하세요. 이 경우 웹 소스를 바꿀 때마다 번들을 다시 만들어야 합니다. [빌드 구조와 검사](docs/decisions/ADR-0071-one-executable.md)

저장소 루트에서는 `rust-toolchain.toml`을 따르므로 `cargo install --locked --path .`도 가능합니다. 위의 `+stable`은 Cargo가 설치할 때 도구 모음이 자동 선택됐다는 경고를 피하기 위해 명시했습니다. 저장소 밖에서는 첫 명령으로 타깃을 준비한 뒤 `cargo +stable install --locked --git https://github.com/nyabia/nyatidraw nyatidraw`를 사용하세요.

Linux에서도 같은 편집기 실행 명령을 사용합니다. Rust 외에 C/C++ 빌드 도구, pkg-config, GPUI용 그래픽·글꼴·입력 라이브러리, Vulkan 드라이버가 필요합니다. 현재 Linux는 마우스 드로잉과 파일 저장을 확인한 실험 단계입니다. 시스템에서 복사한 이미지는 **편집 → 붙여넣기**로 가져올 수 있습니다. 전용 펜 입력과 시스템으로 그림 복사·잘라내기는 아직 지원하지 않습니다. macOS 실행 경로는 실기 검증 전입니다.

데스크톱 오른쪽 위의 **Outlink**로 같은 네트워크의 태블릿에서 이어 그릴 수 있습니다. 터미널에서는 `nyatidraw outlink sketch.png --no-project`로 PNG만 저장합니다. [연결과 인증서 설정](site-docs/src/content/docs/guide/save.md)을 확인하세요. 기본 TCP 포트는 `29470`입니다. 기기를 연결하기 전에 Outlink 화면에서 직접 변경하거나 터미널에서 `--port 29471`처럼 한 번만 지정할 수 있습니다.

웹판은 동일한 Rust 뷰를 WebAssembly로 컴파일합니다. LLVM Clang을 준비한 뒤 실행합니다.

```powershell
rustup update stable
./tools/build-web.ps1
python -m http.server 8768 --bind 127.0.0.1 --directory target/gpui-web/release/public
```

브라우저에서 `http://127.0.0.1:8768/`을 엽니다. 편집기와 저장 Worker는 정적 파일로 배포할 수 있습니다.
UI와 플랫폼 어댑터의 경계는 [공용 GPUI 편집기 결정](docs/decisions/ADR-0066-gpui-editor.md)에 기록합니다.

개발판 설치와 파일 연결:

```powershell
.\tools\install-dev.ps1
```

자세한 동작과 안전 규칙은 [Windows 개발판 설치](docs/development-install.md)를
참고하세요. 자동 테스트는 작품 손상, 입력 전이 손실, 결정성, 히스토리 및 복구
보장처럼 핵심 데이터 위험이 있는 로직에만 둡니다.

## 더 읽기

| 알고 싶은 것 | 문서 |
|---|---|
| 왜 빠른 시작·종료, 자동 저장, GPU 편집을 우선하나? | [제품 원칙](PRODUCT.md) |
| PNG를 고쳐 게임에 쓰고 나중에 다시 편집하려면? | [사용자 안내](https://nyabia.github.io/nyatidraw/docs/) |
| 플랫폼별로 실제 확인한 범위는? | [지원표](docs/platform-support.md) |
| 어떤 소스를 읽고 어디에 결정을 기록하나? | [개발 문서 지도](docs/README.md) |

## 라이선스

NyatiDraw는 [MIT](LICENSE-MIT) 또는 [Apache-2.0](LICENSE-APACHE) 중
하나를 선택하여 사용할 수 있는 이중 라이선스입니다.
타사 코드는 각자의 라이선스를 따릅니다.

## 피드백

버그 제보와 기능 제안은 [이슈](https://github.com/nyabia/nyatidraw/issues)로 받습니다.
현재 외부 코드 기여(PR/MR)는 받지 않으며, 저장소의 PR 기능을 비활성화했습니다.

## AI 생성 고지

이 프로젝트는 OpenAI Codex 등 생성형 AI를 활용해 개발했으며,
소스 코드와 문서에는 AI가 생성하거나 수정한 내용이 포함되어 있습니다.
