# 플랫폼 지원 상태

크로스플랫폼 경계를 설계한 것과 해당 플랫폼을 출시 지원하는 것은 같은
뜻이 아니다. 아래 표는 현재 구현·검증 상태를 구분한다.

| 플랫폼 | 상태 | 근거와 공백 |
|---|---|---|
| Windows | x64 알파 설치판 | GPUI와 네이티브 wgpu 캔버스. 격리 프로젝트에서 마우스 획, Undo/Redo, 정상 종료 후 재열기를 확인했다. 실제 펜·고주사율 입력 지연은 별도 검증 대상이다. [실행 근거](decisions/ADR-0066-gpui-editor.md#검증-범위) |
| Linux | 코어 교차검사 완료 | Linux target에서 `input-platform` 코어 check는 통과했다. 네이티브 Wayland/X11 셸·입력 구현은 없다. |
| 웹 | 공용 GPUI·NTDR 실험판 | Pointer Events 입력, WebGPU 합성, Worker 기반 IndexedDB 복구. 격리 Edge에서 NTDR 다운로드·프로세스 재시작 복원을 확인했다. Windows와 같은 잉크 지연, iPadOS Firefox·Apple Pencil 감촉, 장시간 안정성을 보장하지 않는다. [웹의 범위와 조건](web-support.md) |
| macOS | 명시적 보류 | 이번 구현 단계에서는 native 지원을 deferred로 한다. AppKit 셸·입력 구현은 없다. |

따라서 현재 문서의 “platform-neutral”은 이후 adapter를 수용할 수 있는
구조를 뜻할 뿐, Linux·macOS 네이티브 앱이나 웹의 정식 출시 지원을 뜻하지 않는다.
웹 실험판의 브라우저 접근 가능성과 해당 OS의 네이티브 창·펜·파일 연결 지원은 별개다.
배포본의 버전은 [변경 기록](releases/)에서 확인한다. 터치 에뮬레이션 결과는 실기기 검증과 구분한다.
