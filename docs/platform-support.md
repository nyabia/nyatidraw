# 플랫폼 지원 상태

크로스플랫폼 경계를 설계한 것과 해당 플랫폼을 출시 지원하는 것은 같은
뜻이 아니다. 아래 표는 현재 구현·검증 상태를 구분한다.

| 플랫폼 | 상태 | 근거와 공백 |
|---|---|---|
| Windows | x64 설치판 | GPUI와 네이티브 wgpu 캔버스. 격리 프로젝트에서 마우스 획, Undo/Redo, 정상 종료 후 재열기를 확인했다. 실제 펜·고주사율 입력 지연은 별도 검증 대상이다. [실행 근거](decisions/ADR-0066-gpui-editor.md#검증-범위) |
| Linux | x64 실험 빌드 | 가상 X11과 Weston에서 실행했다. [축소한 Wayland의 합성 입력](measurements/input-precision.md#linux-wayland에서-축소한-직선-확인)을 저장·재열기까지 확인했다. COSMIC 실기 입력과 배포 환경은 미확인이다. |
| 웹 | 공용 GPUI·NTDR 실험판 | Pointer Events 입력, WebGPU 합성, Worker 기반 IndexedDB 복구. 격리 Edge에서 NTDR 다운로드·프로세스 재시작 복원을 확인했다. Windows와 같은 잉크 지연, iPadOS Firefox·Apple Pencil 감촉, 장시간 안정성을 보장하지 않는다. [웹의 범위와 조건](web-support.md) |
| macOS | Apple Silicon 실험 빌드 | gpui-pre-macos 0.3.12에서 사용하는 `map_or_default` 때문에 이 대상만 Rust 1.100.1로 빌드한다. 실기 동작과 입력은 미확인이다. |

따라서 현재 문서의 “platform-neutral”은 이후 adapter를 수용할 수 있는
구조를 뜻할 뿐, Linux·macOS 네이티브 앱이나 웹의 정식 출시 지원을 뜻하지 않는다.
웹 실험판의 브라우저 접근 가능성과 해당 OS의 네이티브 창·펜·파일 연결 지원은 별개다.
배포본의 버전은 [변경 기록](releases/)에서 확인한다. 터치 에뮬레이션 결과는 실기기 검증과 구분한다.
