# NyatiDraw 소스 읽기 지도

[제품 원칙](../PRODUCT.md)의 기준 작업은 게임 폴더에서 그림 하나를 열고 고쳐 저장한 뒤 다시 게임으로 돌아가는 것이다. 아래 순서로 소스를 읽으면, 화면에 보이는 픽셀과 다음 실행에 남는 픽셀이 어디서 갈라지는지 알 수 있다.

| 따라갈 흐름 | 소스와 확인할 경계 |
|---|---|
| Windows에서 PNG 열기 | [실행 진입점](../apps/desktop/src/gpui.rs)의 `main`과 `acquire_or_route` → [PNG 가져오기](../apps/desktop/src/image_import.rs). 같은 이름의 NTDR이 있으면 편집 원본을 우선한다. [Godot 작업 폴더 규약](godot-integration.md) |
| 도구 선택과 실제 잉크 | [공용 화면](../crates/editor-gpui/src/lib.rs)의 `EditorView`는 도구를 보여 준다. Windows의 [실시간 잉크](../apps/desktop/src/live_ink.rs)와 웹의 [brush_input](../apps/web/src/runtime/ink.rs)은 GPU로 칠한 획을 서로 다른 방식으로 확정한다. 웹은 [accept_ink](../crates/web-core/src/drawing/ink.rs)에서 타일을 검증한다. [웹의 획 확정](decisions/ADR-0068-web-ink.md) |
| 선택 변형·확정·취소 | [공용 세션](../crates/editor/src/transform.rs)의 `preview_on_gpu`는 원본과 별도로 포즈만 갱신한다. [합성기](../crates/paint-gpu/src/compositor_affine.rs)의 `update_affine_preview`가 선택한 레이어에서 그 포즈를 표시한다. 확정은 마지막 포즈를 원본 픽셀에 한 번 적용하고, 취소는 초안을 버린다. [Windows 연결](../apps/desktop/src/transform_runtime.rs) · [웹 연결](../apps/web/src/runtime.rs) |
| 웹 자동 저장과 다시 열기 | [저장 Worker](../apps/web-worker/src/lib.rs)의 `RecoveryEngine::stage`와 `accept` 사이에서 IndexedDB 쓰기가 완료되어야 한다. [웹 저장 한계](web-support.md#저장파일-교환) |
| 게임 폴더로 돌아가기 | Windows의 프로젝트 쓰기와 같은 이름의 PNG 내보내기는 성공 여부가 다를 수 있다. [프로젝트 형식](project-format.md), [정상 종료와 실패 복구 결정](decisions/ADR-0009-close-and-export-recovery.md)을 함께 읽는다. |

다른 흐름은 [문서 지도](README.md)에서 찾는다. 예전 Dioxus 화면의 실행 로그는 당시 구현의 증거이며 현재 GPUI 호스트의 성능 측정값이 아니다.
