# NyatiDraw 설계 문서

처음 그릴 때는 [사용자 안내](https://nyabia.github.io/nyatidraw/docs/)를 읽는다. 개발 중 판단이 필요할 때는 질문에 맞는 문서를 고른다.

[제품의 목적](../PRODUCT.md#product-purpose) · [입력 원칙](decisions/ADR-0077-input-and-stroke-path.md) · [GPU 그리기와 저장](decisions/ADR-0072-gpu-ink.md) · [편집기 버튼과 전환](decisions/ADR-0070-editor-controls.md) · [컴팩트 리본과 클래식 메뉴](decisions/ADR-0074-compact-ribbon.md) · [Outlink 저장과 연결](decisions/ADR-0069-outlink.md)

## 문서 지도

| 질문 | 기준 문서 |
|---|---|
| 무엇을 우선하고 무엇을 포기할 수 없나? | [제품 원칙](../PRODUCT.md) |
| 지금 쓸 수 있는 기능과 조건은? | [README](../README.md), [플랫폼 지원](platform-support.md) |
| 그림을 열어서 저장하기까지 어느 소스를 따라가나? | [소스 읽기 지도](briefing.md), [아키텍처](architecture.md) |
| 새 편집기의 대화상자, 테두리, 포커스는 어떤 색을 쓰나? | [편집기 컬러 테마](editor-color-theme.md) |
| 왜 그렇게 만들었고 어떤 결정이 대체됐나? | [결정 색인](decisions/README.md) |
| 왜 GPU를 우선하고 원본과 이력은 어떻게 지키나? | [GPU 미리보기와 작품 확정](decisions/ADR-0075-gpu-previews.md), [보정과 블러](color-adjustments.md), [성능 계약](performance.md) |
| 무엇을 실제 어디서 검증했나? | [측정 기록](measurements/), [배포판별 변경](releases/) |

아래는 작업별 참고 자료다. 날짜가 붙은 기록은 당시 실행 결과이며 현재 지원표가 아니다.

| 문서 | 답하는 질문 |
|---|---|
| [그림 이동](web-artwork-move.md) | 레이어·선택·마스크를 어떻게 미리 보여주며, 손을 놓았을 때 확정본과 일치하는지 어떻게 확인하는가? |
| [드로잉 작업 동선 점검](ux-workflow-review.md) | Procreate/CSP와 비교해 어떤 UX 문제를 고쳤으며, 태블릿·메뉴·레이어 배치는 무엇을 더 바꿔야 하는가? |
| [Procreate·CSP 동선 비교](research/drawing-ux-comparison.md) | 러프·선택·변형·채색·출력에서 무엇을 상시 표시하고 무엇을 문맥에 맞춰 여는가? |
| [현재 우선순위](sprints/current-priorities.md) | 웹 편집 연결·새 그림/최근 그림 다음에 무엇을 결정하며, 아직 무엇을 시작하지 않는가? |
| [실사용 UX 수정 묶음](sprints/ux-feedback.md) | 취소·도구·색상·레이어·자체 연필을 어디까지 구현하고 어느 실행본을 검증했는가? |
| [이번 UX 요청 체크리스트](sprints/ux-feedback-checklist.md) | 요청별로 구현된 것·일부 남은 것·미구현과 최신 빌드 검증을 어떻게 구별하는가? |
| [X/Y 반복 구현 경계](research/repeat-implementation.md) | 반복 표시·읽기 전용 복사본·원본 보존을 왜 저장·획 재생·렌더·입력까지 함께 구현해야 하는가? |
| [브러시 엔진 비교](research/brush-engines.md) | Procreate/CSP/Krita/MyPaint/Fresco에서 어떤 아이디어를 가져오며 무엇은 확인되지 않았는가? |
| [도구 상태 저장](editor-tool-state.md) | 파일 우선·앱 마지막 값 fallback과 웹/데스크톱 양쪽 저장은 어떻게 동작하는가? |
| [필압 매핑 조사](research/pen-pressure-mapping.md) | 향후 앱 레벨 압력 보정을 어디에 두며 기존 브러시·획 재생과 어떻게 구분하는가? |
| [축소 드로잉과 마우스 정밀도](research/high-resolution-mouse-input.md) | 타 제품은 마우스 좌표·곡선을 어떻게 다루며, 정밀도와 Windows 커서 가속을 함께 보존하려면 무엇을 검증해야 하는가? |
| [Krita의 손떨림 보정](research/krita-stabilization-behavior.md) | 손을 멈추거나 펜을 떼면 보정 방식에 따라 획이 어떻게 달라지는가? |
| [정밀 입력과 보정 검증](measurements/input-precision.md) | OS 위치와 웹 입력을 받아 획을 표시하고 저장한 결과가 일치하는가? |
| [획의 확정 구간과 미확정 구간](decisions/ADR-0078-live-stroke-tail.md) | 움직이는 붓 끝을 다시 그릴 때 덧칠과 실행 취소 이력 중복을 어떻게 막는가? |
| [GPUI Fast 창 합성 실험](measurements/gpui-fast-composition.md) | WGPU 캔버스와 GPUI 팝업의 표시 순서와 입력이 일치하는가? |
| [2026-09-08 완료 타일 중복 복사](status-completion-adoption-2026-09-08.md) | 연속 획의 CPU 재복사를 얼마나 제거했고 재시작 검사는 무엇이 남았는가? |
| [2026-09-08 초기 실행·프레임 진단](status-frame-triage-2026-09-08.md) | 간헐적 초기 실행 정지와 입력 tail을 같은 실행 경계로 어떻게 좁혔는가? |
| [2026-09-08 렌더 격리·CPU 합성](status-performance-2026-09-08.md) | Windows 렌더 대기·창 수명·동일 4K 전후 성능을 어떻게 검증하는가? |
| [2026-09-08 다음 알파판](status-plan-2026-09-08.md) | Save As·알파 파일 연결·종료 안정성을 어떻게 통합 검증하는가? |
| [공개 알파판 계획](public-alpha-plan-2026-09-06.md) | 무료 홈페이지·CI·설치·업데이트를 어디까지 구현하는가? |
| [Windows 배포](releasing.md) | GitHub에서 빌드·홈페이지·설치판을 어떻게 운영하는가? |
| [2026-09-05 현황과 실행 계획](status-plan-2026-09-05.md) | 코드 기준으로 무엇이 구현됐고 Sprint 1~3를 어떤 순서로 닫는가? |
| [소스 읽기 지도](briefing.md) | 열기·입력·저장·복구는 어떤 모듈을 거치는가? |
| [전체 아키텍처](architecture.md) | 입력·드로잉·문서·렌더·저장은 어떻게 분리되는가? |
| [성능 계약](performance.md) | “빠르다”를 무엇으로 측정하고 언제 실패로 판정하는가? |
| [프로젝트 및 저장](project-format.md) | 빈 파일 초기화, 저장, export, 종료는 어떻게 안전하게 연결되는가? |
| [네이티브 획 저장과 복구](decisions/ADR-0086-native-stroke-saves.md) | [현재 정책의 계측](measurements/native-idle-saves.md)과 [초기 실험](measurements/native-stroke-saves.md). 한 획씩 되돌리면서 여러 획을 함께 저장하면 쓰기량, 지연, 메모리와 복구 범위가 어떻게 달라지는가? |
| [초기 구현 기록](implementation.md) | 초기 Windows 프로토타입에서 무엇을 검증했는가? |
| [편집기 UI 목표](editor-ui-target.md) | 현재 화면의 각 도구·패널·캔버스가 무엇을 의미하며 무엇이 아직 장식인가? |
| [Windows 개발판 설치](development-install.md) | GPUI 개발 빌드를 어떻게 설치하고 `.ntdr` 더블클릭과 안전한 제거를 연결하는가? |
| [Godot 작업 폴더와 PNG 연결](godot-integration.md) | PNG를 NyatiDraw로 열 때 sibling `.ntdr`을 어떻게 찾고 안전하게 생성하는가? |
| [스프린트 계획](sprints/README.md) | 어떤 순서와 통과 조건으로 구현하는가? |
| [결정 기록](decisions/README.md) | 무엇을 확정했고 무엇을 기술 스파이크에 남겼는가? |
| [플랫폼 지원](platform-support.md) | 어떤 플랫폼이 구현·검증·보류 상태인가? |
| [웹 실험판](web-support.md) | 브라우저판은 어떤 엔진·저장 형식을 쓰며, 어떻게 실행하고 어디까지 검증했는가? |
| [웹 임베딩 SDK](web-embedding.md) | iframe 또는 새 창에서 편집하고 호출 페이지에 PNG를 어떻게 반환하는가? |
| [문서 사이트 운영](../site-docs/README.md) | Markdown 문서·검색·범용 유저스크립트를 어떻게 빌드하고 배포하는가? |
| [웹 연동 검증](measurements/web-integration.md) | 저장 격리·호출 검증·실패 복구를 실제 브라우저에서 어디까지 확인했는가? |
| [공용 편집 실행](decisions/ADR-0064-shared-editor-commands.md) | 웹의 빠진 기능을 복제 없이 어떻게 연결하며, 데스크톱에서 저장 위치 없이 새 그림을 어떻게 시작하는가? |

## 문서를 고칠 때

사용법은 [공개 안내 원본](../site-docs/src/content/docs/), 구현 경계는 아키텍처, 결정의 이유는 ADR, 수치와 실행 조건은 측정 기록에 둔다. 다른 문서에서는 같은 설명을 복사하지 말고 해당 문단을 연결한다. 동작 변경은 배포 전이라도 설치판과 구분한다. 기존 버전의 기록은 그 버전을 재현하는 근거로 보존한다.

검증·테스트 절차는 [작업 규칙](../AGENTS.md#evidence)을 따른다. 목표 수치와 측정값을 나누고, 작품을 바꾸는 기능은 확정한 뒤 다시 열어 같은 결과가 나오는지 확인한다.
