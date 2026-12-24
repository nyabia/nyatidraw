# 전체 아키텍처

[소스 읽기 지도](briefing.md)는 열기·입력·저장 흐름을 실제 파일에 연결한다.
데스크톱과 웹은 GPUI 편집 화면과 wgpu 브러시를 공유한다. 입력 전달, 화면 표시,
[파일 저장과 복구](web-support.md#구조와-소유권)는 호스트가 담당한다.

## 설계 원칙

[제품의 목적](../PRODUCT.md#product-purpose)은 그림을 열고 그리며 결과를 비교한 뒤 안전하게 저장하고 닫을 때까지 작업 흐름을 지키는 것이다. 데스크톱과 웹 모두 대량의 픽셀 연산과 표시를 GPU에 맡긴다. CPU 작업과 GPU 사이의 전송, 동기 대기를 최소화한다.

입력과 표시 경로에서 저장 대기를 없앤다. [획](decisions/ADR-0072-gpu-ink.md)과 [보정·필터](decisions/ADR-0075-gpu-previews.md)는 GPU가 만든 픽셀을 그대로 확정한다. 복구에는 디바이스가 사라져도 읽을 수 있는 타일과 해시가 필요하다.

```text
플랫폼 샘플 → 좌표 변환 → 선택한 보정 → 브러시 평가와 dab 간격 계산
                                          ↓
                              GPU 이미지·마스크 타일
                                   ├─ 합성 → 표시
                                   └─ End → 변경 타일 복사
                                             ↓ 비동기 읽기
                                  범위·알파 검증 → 불변 타일
                                   ├─ 데스크톱 → writer → 확정된 루트
                                   └─ 웹 → 편집 이력 → 복구 Worker
```

## 런타임 상태

### Document model

저장되는 의미 상태다. 캔버스, 레이어 트리, content root, 색상 규약, 선택 영역, history head를 가진다. GPU handle과 UI signal은 절대 포함하지 않는다.

새 문서는 투명한 래스터 레이어 하나에서 시작한다. [레이어 트리](../crates/document/src/layers.rs)는
보이지 않는 최상위 그룹 아래에 래스터와 사용자 그룹을 아래에서 위 순서로 담는다.
노드 ID는 트리 안에서 고유하다. 최상위 그룹은 항상 표시되고 불투명도는 100%다.
그룹을 자기 자손 아래로 옮기는 등 트리가 잘못되는 변경은 적용 전에 거부한다.

`CanvasSpec`은 유한한 page의 권위 있는 경계다. 문서 좌표의 page는
`[0, width) × [0, height)`이고 checkerboard와 page 판정은 이 범위 안에서만
적용한다. signed sparse tile plane은 page 바깥 artwork도 보존·표시하며,
후속 transform으로 다시 page 안에 들어올 수 있게 durable 상태로 유지한다.
thumbnail, navigator, export는 항상 유한 page로 crop한다. viewport의 dark
workspace와 black outside border는 presentation chrome이며 artwork가 아니다.

### Active stroke

아직 commit되지 않은 입력과 GPU working tile 집합이다. stroke begin에서 영향을 받은 원본 tile root를 잡고, dab batch마다 작업 타일을 갱신한다. 프로세스가 비정상 종료되면 마지막으로 저장이 완료된 상태까지 복구할 수 있다. 펜을 뗀 시점과 저장이 끝나는 시점은 다르다.

### Render state

wgpu device, queue, surface, tile atlas, composite cache, pipelines와 overlay를 소유한다. 언제든 document snapshot에서 재생성할 수 있어야 한다.

### Editor session

뷰 위치, 선택 도구·레이어, 패널 배치와 확정 전 변형을 관리한다.
[도구 설정](editor-tool-state.md)은 프로젝트에 남은 값이 우선이고, 없으면 앱의 마지막 값을 사용한다.
[패널 배치](../crates/api/src/dock.rs)는 캔버스, 도구, 내비게이터, 레이어, 세부 도구, 색상,
히스토리, 도구 속성, 크기 빠른 선택과 도구막대 세 종류를 구분한다.
필수 패널 누락, 중복, 잘못된 활성 탭이나 지나치게 깊은 분할은 거부한다.

### UI projection

편집 화면이 구독하는 작은 불변 모델이다. 타일 픽셀, 필압 샘플, GPU 핸들은 포함하지 않는다. UI 갱신은 도구·레이어·저장 상태처럼 조작에 필요한 변화로 제한한다.

`UiProjection` revision은 semantic publish마다 checked increment한다. Desktop
control은 실행 시점의 authoritative mailbox revision으로 bounded
`CommandEnvelope`를 만들고, renderer가 `EditorEvent`와 새 projection을 함께
publish한다. 오래된 projection은 최신 UI/mailbox를 덮을 수 없다. `api` crate는 `input`에 의존하지 않으며 command type에는 `StylusSample`을 담지 않는다. 네이티브 펜 샘플은 UI 상태를 거치지 않는다.

## 실시간 잉크 경로

1. 펜은 필압과 시각을 함께 보존한다. 마우스는 OS 또는 브라우저가 보낸 위치와 이동 이력을 사용한다. [입력 원칙](decisions/ADR-0077-input-and-stroke-path.md)에 따라 정수로 받은 위치도 소수 정밀도로 문서 좌표에 옮긴다.
2. 입력 큐는 전환점을 보존한다. 기본 큐와 재시도 큐가 모두 소진되면 불연속을 한 번 알리고 부분 획을 취소한다. 다음 Begin부터 다시 받는다.
3. `input`의 `StrokePath`가 문서 좌표에 손떨림 보정을 적용한다. `brush`는 확정된 경로에서 필압과 간격에 따라 자국을 만든다. [수정 가능한 붓 끝](decisions/ADR-0078-live-stroke-tail.md)은 확정 지점의 브러시 상태를 복제해 평가한다.
4. `paint-gpu`가 새 타일을 건드리기 전에 취소용 원본을 확보한다. 확정한 획과 붓 끝이 겹치는 타일은 GPU에서 따로 보관해 붓 끝만 교체한다. 마스크와 문지르기·흐리기도 같은 순서를 따른다.
5. End에서 남은 경로를 확정하고 다음 획이 타일을 덮기 전에 복사를 제출한다. 네이티브 writer는 해당 제출의 완료를 기다리고, 웹은 매핑 콜백으로 받는다. 취소된 획은 원본으로 복원한다.
6. `stroke`가 범위와 픽셀을 검증한다. 바뀐 타일만 이력과 저장 대상이다. 네이티브는 저장 성공 뒤 편집기에 반영하며, 웹은 편집 이력을 먼저 확정하고 별도로 복구본을 기록한다.
7. GPU 표시 캐시로 처리할 수 없는 큰 획은 데스크톱에서 타일 단위로 GPU에 보낸다. 처리 실패를 빈 획이나 저장 성공으로 취급하지 않는다.

[Linux의 화면 표시](decisions/ADR-0079-linux-gpui-canvas.md)에는 GPUI가 공유한 GPU 장치와 동적 텍스처를 쓴다. 새 화면이 준비되면 대기 중인 이전 표시 요청은 교체할 수 있다. 입력과 그림 저장은 이 대기열을 거치지 않는다.

## 타일과 합성

- sparse signed tile coordinates를 사용한다.
- signed sparse layer plane의 바깥 좌표는 page crop 때문에 삭제하지 않는다.
- 문서의 기본 단위는 128×128 픽셀이다. GPU 합성기는 페이지 크기의 레이어·그룹 텍스처와 페이지 경계 밖 타일을 위한 한정된 아틀라스를 함께 사용한다.
- 진행 중인 획은 되돌릴 수 있게 필요한 원본 타일을 따로 확보한다. 획을 지우거나 확정하기 전에 다음 획이 덮을 수 있는 결과를 분리한다.
- 레이어 순서, 그룹의 표시 여부와 불투명도는 [합성기](../crates/paint-gpu/src/compositor.rs)에서 처리한다. 그룹의 불투명도는 자식들을 합친 결과에 한 번만 적용한다.
- 축소용 밉맵은 필요한 시점에 갱신한다. [내비게이터와 레이어 미리보기](decisions/ADR-0072-gpu-ink.md)도 캔버스의 GPU 장면에서 읽는다.
- 장치를 잃으면 저장한 타일로 확정본을 복구한다. 전송하지 못한 획을 저장했다고 표시하거나 다른 래스터화 결과로 대체하지 않는다.

## 입력과 저장의 실행 위치

| 실행 위치 | 맡는 일 | 피해야 하는 일 |
|---|---|---|
| 네이티브 UI·입력 | GPUI, 플랫폼 창 배치, 입력 수집과 전달 | GPU 완료나 파일 쓰기를 기다리며 입력 차단 |
| 네이티브 렌더 스레드 | 브러시 평가, GPU 명령 제출, 미리보기와 화면 표시 | 변경 타일의 압축과 디스크 동기화 |
| 네이티브 프로젝트 writer | GPU 타일 수신과 검증, 편집 순서대로 프로젝트 확정 | 화면에 표시 중인 타일을 직접 변경 |
| 웹 편집기 | 입력, WebGPU 표시, 타일 수신 뒤 편집 이력 갱신 | 수신이 끝나기 전에 획이 확정됐다고 간주 |
| 웹 저장 Worker | 복구본 준비와 IndexedDB 저장 | 쓰기 성공 전 복구 가능 상태로 표시 |
| PNG 내보내기 | 확정본을 출력하고 세대 확인 후 교체 | 진행 중인 붓자국을 읽거나 이전 출력으로 최신 파일 덮어쓰기 |

[입력 큐](../crates/input-queue/src/lib.rs)는 여유가 부족해지면 이동 샘플의 끝점, 필압 극값,
곡률이 큰 지점을 우선한다. 기본 큐와 재시도 큐가 모두 차면 처음 잃은 샘플의 순서와 단계를
한 번 기록하고 해당 획을 격리한다. 앞서 받은 샘플을 처리한 뒤 작업 타일을 원복하고
다음 `Begin`에서 재개한다. 부분 획을 저장하지 않는다.

## crate 구조

```text
nyatidraw/
├── src/                  # 단일 데스크톱·CLI, 플랫폼 캔버스와 Outlink
├── web/                  # editor, worker, bundle
├── crates/
│   ├── api/              # command, event, projection contracts
│   ├── document/         # canvas, layers, color, vector-neutral model
│   ├── input/            # StylusSample and platform-neutral processing
│   ├── input-platform/   # 장치 입력 정규화, Windows 마우스 정밀도
│   ├── input-queue/      # 입력 큐와 불연속 처리
│   ├── brush/            # preset, dynamics, resampler, recorded stroke
│   ├── tiles/            # keys, roots, COW/storage representation
│   ├── paint-gpu/        # working tiles and paint pipelines
│   ├── paint-cpu/        # 확정 타일 기반 편집·출력, 마스크 자료 구조
│   ├── stroke/           # 획 봉인, 변경 타일·저장본 검증
│   ├── history/          # DAG, roots, timelapse records
│   ├── project/          # repository trait, wire schema, migrations
│   ├── project-redb/     # native repository backend
│   ├── project-web/      # 웹 복구 및 프로젝트 교환
│   ├── editor/           # 공용 편집 명령·세션
│   ├── editor-ui/        # 편집기 표시 모델과 미리보기
│   ├── editor-gpui/      # 데스크톱·웹 공용 편집 화면
│   ├── web-core/         # 웹 문서·히스토리·자원 한도
│   ├── web-host/         # WebGPU, 브라우저 입력과 파일 연결
│   ├── outlink/          # 외부 기기 편집 세션
│   ├── png-io/           # PNG 입출력
│   └── diagnostics/      # tracing and latency probes
└── docs/
```

## 의존성 규칙

`document`, `input`, `brush`, `tiles`, `history`는 UI·GPU·저장소 타입에 의존하지 않는다. `stroke`가 다루는 확정 결과와 writer가 받는 불변 `ProjectCommitBatch`는 화면에 제출한 GPU 명령과 구별한다. 플랫폼별 호스트 경계는 [공용 GPUI 결정](decisions/ADR-0066-gpui-editor.md)에 있다.
