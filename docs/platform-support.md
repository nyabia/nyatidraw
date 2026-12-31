# 플랫폼 지원 상태

크로스플랫폼 경계를 설계한 것과 해당 플랫폼을 출시 지원하는 것은 같은
뜻이 아니다. 아래 표는 현재 구현·검증 상태를 구분한다.

| 플랫폼 | 상태 | 근거와 공백 |
|---|---|---|
| Windows | x64 설치판 | GPUI와 네이티브 wgpu 캔버스. 격리 프로젝트에서 마우스 획, Undo/Redo, 정상 종료 후 재열기를 확인했다. 실제 펜·고주사율 입력 지연은 별도 검증 대상이다. [실행 근거](decisions/ADR-0066-gpui-editor.md#검증-범위) |
| Linux | x64 실험 빌드 | 가상 X11과 Weston에서 [GPUI의 GPU 텍스처 합성](measurements/gpui-fast-composition.md), 팝업, 축소한 캔버스의 입력, 저장 및 재열기를 확인했다. COSMIC 실기 입력과 배포 환경은 미확인이다. |
| 웹 | 공용 GPUI·NTDR 실험판 | Pointer Events 입력, WebGPU 합성, Worker 기반 IndexedDB 복구. 격리 Edge에서 NTDR 다운로드·프로세스 재시작 복원을 확인했다. Windows와 같은 잉크 지연, iPadOS Firefox·Apple Pencil 감촉, 장시간 안정성을 보장하지 않는다. [웹의 범위와 조건](web-support.md) |
| macOS | Apple Silicon 실험 빌드 | 다른 데스크톱과 같은 Rust stable을 사용한다. 실기 동작과 입력은 미확인이다. |
| iPadOS | [개발 빌드](../ios/README.md) | iPadOS 17 이상. 공용 GPUI 편집기, 네이티브 Metal 캔버스 및 저장 경로를 사용한다. 기기 설치에는 Xcode 서명이 필요하다. Apple Pencil 실기 입력은 미확인이다. |

따라서 현재 문서의 “platform-neutral”은 이후 adapter를 수용할 수 있는
구조를 뜻할 뿐, Linux·macOS 네이티브 앱이나 웹의 정식 출시 지원을 뜻하지 않는다.
웹 실험판의 브라우저 접근 가능성과 해당 OS의 네이티브 창·펜·파일 연결 지원은 별개다.

Windows에서는 그리기 창에만 [SetWindowFeedbackSetting](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-setwindowfeedbacksetting)의 [FEEDBACK_PEN_PRESSANDHOLD](https://learn.microsoft.com/windows/win32/api/winuser/ne-winuser-feedback_type)를 끈다. 펜 옆 버튼, 터치 제스처, 브러시 커서나 시스템 전체 설정은 변경하지 않는다. 드라이버가 자체적으로 표시하는 효과와 웹 브라우저의 제스처는 이 설정의 대상이 아니다.
배포본의 버전은 [변경 기록](releases/)에서 확인한다. 터치 에뮬레이션 결과는 실기기 검증과 구분한다.

## 그리기 입력

[입력과 선 보정](decisions/ADR-0077-input-and-stroke-path.md)에 따라 자유 획마다 한 가지 위치 출처를 쓴다. 선 보정은 문서 좌표로 변환한 뒤에만 적용한다. [측정 기록](measurements/input-precision.md)에서 실장치와 합성 입력을 구분한다.

| 환경 | 0.1.41의 마우스 경로 |
| --- | --- |
| Windows | OS 커서의 위치와 가속을 따른다. 두 창 메시지의 위치와 시각을 모두 식별할 수 있으면 `GetMouseMovePointsEx`에서 그 사이의 이동도 받아 시간 순으로 사용한다. 경계가 불확실하면 창이 전달한 위치만 사용한다. |
| Wayland | GPUI가 전달하는 논리 좌표를 사용한다. 컴포지터가 정한 포인터 위치를 따라가며 소수부를 보존한다. |
| X11 | GPUI의 XI2 좌표 변환 단위를 바로잡고 소수부를 유지한다. |
| macOS | GPUI의 논리 좌표와 화면 배율을 유지한다. 실기 검증 전이다. |
| 웹 | 브라우저가 제공하는 포인터 위치를 사용한다. [웹 입력 조건](web-support.md)을 참고한다. |

## 메뉴와 붙여넣기의 로컬 검증

Linux 0.1.41은 [GPUI Fast](decisions/ADR-0079-linux-gpui-canvas.md)가 제공하는 GPU 장치에 그림을 그려 편집기 안에 표시한다. X11과 Wayland 모두 같은 방식이다. Windows·macOS·웹은 기존 GPUI 백엔드를 유지한다. [비교와 검증 기록](measurements/gpui-fast-composition.md)에 실험 환경과 한계가 있다.

Linux 통합본의 가상 X11과 Weston에서는 투명 PNG 붙여넣기, 취소, 적용, 실행 취소, 다시 실행 뒤 정상 종료와 NTDR 재열기를 확인했다. 두 환경의 내용 루트와 내보낸 PNG의 불투명·반투명 픽셀 수가 같았다. 강제로 소프트웨어 Vulkan을 쓰는 가상 X11에서 이전 백엔드와 새 백엔드 모두 화면이 검게 보였다. 실제 장치에 이 결과를 일반화하지 않는다.

### 필터 미리보기와 키보드

[보정창](decisions/ADR-0075-gpu-previews.md)의 블러 반경을 조절했다. 숫자 입력 중 Enter는 해당 값을 미리 보고, 슬라이더에 포커스가 있을 때 Enter는 효과를 적용한다. 브라우저에서 숫자 칸의 Enter가 줄바꿈 이벤트로 다시 전달되어 같은 키로 미리보기와 확정이 모두 실행되던 문제를 고쳤다.

| 로컬 환경 | 확인한 결과 |
| --- | --- |
| Windows 11, DX12, RTX 3080, 개발 빌드 | 시험 창에만 마우스와 키 메시지를 보냈다. 한 번 클릭한 뒤 Enter, 짧은 간격으로 왕복하고 바로 Enter, 같은 동작 후 적용 버튼을 누른 결과가 동일한 4px 블러 PNG였다. Esc와 반경 0은 원본 PNG와 같았다. 별도 프로세스에서 적용·취소 파일을 다시 열었을 때 이력은 각각 두 건과 한 건이었다. |
| Edge, WebGPU, release WASM | 화면의 같은 영역에서 4px 숫자 입력과 슬라이더 미리보기, 빠른 왕복 뒤 Enter와 적용 버튼의 결과가 같았다. 숫자 입력 후 Enter 한 번으로는 창이 닫히지 않았다. Esc, 반경 0, 실행 취소 결과가 시작할 때와 일치했다. |
| Linux의 가상 X11과 Weston, release | 같은 창에서 4px를 입력해 미리 본 뒤 Esc를 누르면 원래 표시로 돌아왔다. 한 번 클릭한 값의 미리보기와 Enter 적용 후의 해당 영역이 같았다. [빠른 드래그와 재열기 검증](measurements/gpui-fast-composition.md)도 참조한다. |

### 전환 전 확인한 범위

0.1.40 이후 개발본의 결과다. [클래식 메뉴](decisions/ADR-0074-compact-ribbon.md)와
[외부 그림 붙여넣기](decisions/ADR-0050-artwork-clipboard.md)의 범위를 구분한다.

- Linux 가상 X11과 Weston Wayland에서 파일 메뉴를 열고 편집과 애니메이션으로 마우스를 옮겼다.
  이전 빌드는 메뉴를 열 때 메뉴와 겹치지 않는 캔버스 영역도 일시적으로 바뀌었다.
  변경 후에는 각 동작 직후 650ms 동안 표본으로 읽은 80×80 영역이 그대로였고 메뉴는 포인터를 따라 바뀌었다.
  두 환경에서 투명 PNG를 클립보드로 전달하고 취소와 적용을 확인했다. X11에서는 실행 취소·다시 실행 후 파일을 다시 열어 위치와 알파도 확인했다.
- Edge에서는 메뉴 전환, 합성 붙여넣기 이벤트와 권한 요청을 대체한 메뉴 읽기, 숫자 입력란 보호,
  저장한 NTDR의 새 프로세스 재열기를 검사했다. 실제 브라우저의 클립보드 권한 처리는 별도 검증이 필요하다.
- Windows에서는 이 NTDR을 열어 레이어와 캔버스 위 메뉴를 확인했다. PNG·DIB와 파일 목록은
  시험용 메모리에서 검사했다. 실제 시스템 클립보드 왕복, 모든 표시 프레임의 안정성 및 macOS 동작은 확인하지 않았다.
