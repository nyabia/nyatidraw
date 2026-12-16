# Web embedding (v1)

NyatiDraw Web은 새 빈 그림을 iframe 또는 별도 창에서 열고, 사용자가 **Done**을 누르면 호스트에 이미지 파일 하나를 반환한다. 기본은 선택한 편집 프레임의 PNG다. 호스트가 WebP를 요청하면 무손실 정지 이미지 또는 전체 타임라인을 받을 수 있다. iframe은 지정한 편집 UI만 보인다. 팝업은 전체 편집 UI를 유지한다. [동작 예제](../web-integration/demo.html)와 [ES module SDK](../web-integration/nyatidraw.js)는 빌드된 Web 앱의 `integration/` 경로에도 복사된다.

이 모드는 독립 실행 Web 앱의 작업 공간을 열거나 수정하지 않는다. 기본은 1024×768 투명 캔버스, Pen, 10px, `#000000`, 불투명도 1이다. 복구를 설정하지 않은 세션은 매번 새 그림으로 시작하므로 프레임이나 팝업을 닫으면 편집 중인 그림을 잃을 수 있다. v1은 초기 PNG/NTDR 가져오기를 제공하지 않는다. 자동 업로드·게시·클립보드 복사는 하지 않는다.

## 빠른 통합

일반 SNS 작성창에 그림을 보내는 것만 필요하면 SDK 대신 일반 웹판의 **PNG 복사**를
사용한다. [사용 문서](https://nyabia.github.io/nyatidraw/docs/guide/save/)에
복사·붙여넣기 흐름을 정리했다. 사용자가 직접 누를 때만 복사하며 자동 첨부하지 않는다.
사이트별 작성창 버튼은 [범용 유저스크립트](https://nyabia.github.io/nyatidraw/docs/integration/userscript/)를 사용한다.

SDK와 편집기 파일을 함께 제공하면 SDK의 기본 `editorUrl`은 모듈 위치의 한 단계 위다. 다른 위치의 편집기를 쓰면 `editorUrl`을 명시한다. 둘 다 HTTPS 또는 localhost 개발 URL이어야 한다.

```html
<div id="drawing" style="height: 70vh"></div>
<script type="module">
  import { mountNyatiIframe, openNyatiPopup } from "/draw/integration/nyatidraw.js";

  const options = {
    // editorUrl: "https://example.com/draw/",
    config: {
      canvas: { width: 1200, height: 800 },
      exportFormat: "webp", // Omit for legacy-compatible PNG.
      animation: true, // Include the timeline if the project has multiple frames.
      tool: "pen", size: 10, color: "#000000", opacity: 1,
      ui: { layers: false, navigator: false },
    },
    async onComplete({ blob, bytes, width, height }) {
      // blob.type matches the actual encoded image. Reject/throw if acceptance fails.
      await saveDrawing(blob, width, height);
    },
    onCancel() { /* The user chose Cancel or Close inside the editor. */ },
    onError(error) { console.error(error); },
    onClose({ reason }) { console.log(reason); },
  };

  const embedded = mountNyatiIframe(document.querySelector("#drawing"), options);
  embedded.ready.catch(error => console.error(error));

  // Call this synchronously inside a user click handler; do not await first.
  document.querySelector("#open-popup").addEventListener("click", () => {
    const popup = openNyatiPopup(options);
    popup.ready.catch(error => console.error(error));
  });
</script>
```

`onComplete`은 필수다. 결과는 `{ blob, bytes, mime, filename, width, height, requestId, signal }`이다. `mime`과 권장 파일명은 `image/png`·`drawing.png` 또는 `image/webp`·`drawing.webp`다. 호스트가 이 콜백에서 저장·수락 작업을 완료하면 SDK가 확인 응답을 보내고 편집기를 닫을 수 있다. 콜백이 예외를 던지거나 반환한 Promise가 거부되거나 12초 안에 끝나지 않으면 편집기는 열린 채로 오류와 재시도/직접 다운로드 경로를 보여준다. 시간 초과 시 `signal`이 abort된다. `onCancel({signal})`도 Promise를 반환할 수 있으며, 거부·시간 초과되면 편집기는 열린다. 호스트가 별도로 구현하지 않는 한 서버 전송은 일어나지 않는다.

시간 초과는 호스트의 비동기 저장이 실제로 취소되었다는 증거가 아니다. 저장 요청에는 `signal`을 전달하고, 이미 제출된 요청이 늦게 완료되거나 사용자가 Done을 다시 누를 수 있으므로 호스트 저장을 자체 그림 ID나 콘텐츠 해시 기준으로 중복 처리 가능하게 설계한다. 늦게 끝난 콜백은 이전 요청에 대한 확인 응답을 보내지 않는다.

`ready`는 초기화 성공 시 resolve한다. `element`(iframe) 또는 `window`(팝업) 속성으로 열린 표면을 얻을 수 있다. `dispose()`는 연결 창을 닫으므로, 진행 중인 그림이 있을 수 있다면 사용자에게 확인을 받은 뒤 호출한다. 정상 Done/Cancel 뒤에는 `onClose({reason})`가 `completed`/`cancelled`로 호출된다. 팝업을 브라우저 UI로 직접 닫으면 `window-closed`, `dispose()`는 `disposed`다.

### 브라우저에서 작업 복구

복구가 필요한 호스트는 SDK 옵션 `recoveryKey`에 **소문자 16진수 32자**를 전달한다. 로그인한 계정과 그 계정의 미완료 그림마다 `crypto.getRandomValues`로 새 키를 만들고, 다시 열 때 같은 키를 쓴다. 로그인이나 세션 ID를 복구 키로 쓰지 않는다. 성공적으로 첨부한 뒤에는 호스트가 그 키를 폐기하고 다음 그림에 새 키를 발급한다. `onComplete`에서 이미지를 받았다는 이유만으로 폐기하면 안 된다.

```js
const options = {
  recoveryKey: unfinishedDrawingKey,
  config: { canvas: { width: 1920, height: 1080, background: "white" } },
  async onComplete({ blob, signal }) {
    await attachToOriginalDraft(blob, { signal }); // 실패하거나 대상 초안이 바뀌면 throw
    retireUnfinishedDrawingKey(unfinishedDrawingKey);
    return { attached: true };
  },
};
```

같은 브라우저 프로필·저장소 구획에서 같은 호스트 출처와 키로 연결하면 마지막 저장이 끝난 작업의 레이어와 크기를 복원한다. 새 세션 ID를 써도 복구되지만, 다른 호스트 출처·키나 독립 실행 웹판과 작업을 공유하지 않는다. 같은 작업을 두 창에서 동시에 열면 두 번째 창은 편집을 시작하지 않는다. 취소, 창 닫기, 첨부 실패, `{ attached: true }`가 없는 수락에서는 마지막 저장본을 삭제하지 않는다. 폐기한 미완료 키로 완료된 그림을 자동 복원하지 않는다.

편집기에서 **자동 복구 저장됨**을 확인한다. 저장이 차단되거나 브라우저 저장 한도를 넘으면 작업 파일을 직접 내려받는다. 복구는 이 브라우저의 임시 저장이며 마지막 저장 후 30일이 지나거나 브라우저 데이터를 지우면 다시 열 수 없다. 저장소 구획당 미완료 그림을 최대 16개 저장하고, 한도에 이르면 기존 그림을 덮어쓰지 않는다. 호스트에는 복구 파일이 전달되지 않으며, 같은 출처에 호스팅한 페이지와 브라우저 저장소가 보안상 격리된다는 뜻은 아니다.

## 설정 범위

| 키 | 허용 범위 | 기본값 |
| --- | --- | --- |
| `canvas.width`, `canvas.height` | 각각 1–4096 정수, 합계 최대 16,777,216 픽셀 | 1024, 768 |
| `canvas.background` | `transparent` 또는 `white` | `transparent` |
| `exportFormat` | `png` 또는 `webp` (무손실, 알파 보존) | `png` |
| `animation` | `exportFormat: "webp"`에서 `true`이면 여러 프레임이 있는 문서는 움직이는 WebP로 받는다. 한 프레임이면 정지 WebP다. | `false` (선택 프레임만) |
| `tool` | `pen`, `pencil2h`, `pencil2b`, `brush`, `eraser` | `pen` |
| `size` | 0.1–2000px (연필 0.1–200px); 가장 가까운 0.1px로 반올림 | 10 |
| `color` | `#RRGGBB` | `#000000` |
| `opacity` | 0.01–1 | 1 |
| `ui` | 아래 키 각각 boolean | 모두 `true` |

`ui` 키는 `toolbar`, `tools`, `brush`, `colors`, `layers`, `history`, `navigator`다. 지정하지 않은 키는 표시된다. 이 표시 설정은 iframe에서만 적용되며 팝업은 전체 UI다. 초기값은 세션의 새 문서와 편집 도구에 적용된다. 이미 열린 편집기의 설정을 바꾸는 API는 v1에 없다.

`white`는 편집 가능한 흰색 래스터 레이어 `White`를 맨 아래에 만들고, 그 위의 투명한 `Layer 1`을 선택한다. `transparent`는 기존처럼 투명 레이어 하나를 만든다. 배경도 브라우저의 레이어·타일 한도를 사용한다. 복구된 그림의 크기·레이어에는 이 옵션이 적용되지 않는다.

넓은 화면에서는 도킹 패널을 쓴다. 좁거나 낮은 브라우저 창에서는 캔버스부터 열리고,
도구·브러시·색상·레이어 버튼으로 각 화면을 열 수 있다. 같은 버튼이나 **그림으로**를
누르면 캔버스로 돌아온다. 하단 **더 보기**에서 확대·축소하거나 그림을 화면에 맞춘다.
확대된 그림을 이동하려면 **도구 → 화면 이동**을 선택한 뒤 캔버스 위를 손가락으로 끈다.
이어서 펜이나 브러시를 다시 선택하면 그리기를 계속할 수 있다. 패널 숨김은 UI 설정이지 보안 경계가 아니다.

## 호스팅과 보안

- WebGPU, JavaScript, secure context가 필요하다. HTTPS를 쓰고, 로컬 개발만 `http://localhost`/`127.0.0.1`/`[::1]`를 쓴다. `file:` 페이지는 지원하지 않는다. 브라우저에서 WebGPU가 불가능하면 편집기의 오류를 그대로 안내한다.
- iframe을 직접 만들 경우 `sandbox="allow-scripts allow-same-origin allow-downloads"`를 포함한다. 호스팅 서버의 `Content-Security-Policy: frame-ancestors`도 실제 호스트를 허용해야 한다. SDK는 sandbox 속성을 설정한다.
- 팝업은 사용자 클릭 핸들러 안에서 동기적으로 열어야 한다. 팝업 차단, `Cross-Origin-Opener-Policy`에 의한 opener 분리, `window.open` 차단은 반환 채널을 끊을 수 있다. 이 경우 호스트에 오류를 표시하고, 편집기에서 직접 PNG/NTDR 다운로드를 사용하게 한다. 호스트와 편집기 서버의 COOP 헤더를 함께 점검한다.
- 호스트와 편집기는 `postMessage`의 정확한 origin, 창 참조, 임의 세션 ID, 프로토콜 버전을 확인한다. `*` 또는 `null` origin을 수신 대상으로 사용하지 않는다. 편집기 URL은 신뢰할 수 있는 배포 주소로 지정한다. 서로 다른 출처에서 SDK 모듈을 직접 가져오면 그 서버가 일반적인 ES module CORS 정책도 충족해야 한다.
- SDK는 협의한 MIME, 바이트 수, PNG의 IHDR 또는 WebP의 RIFF/VP8L 헤더와 치수를 검사한다. 이 검사는 이미지 디코딩이나 서버 측 파일 검증을 대신하지 않는다.

## 메시지 계약

SDK와 편집기 간 메시지는 `{channel:"nyatidraw",version:1,session,type,...}`다. URL은 `nyatiMode=embed|popup`, `hostOrigin`, 새 `session`을 전달한다. 흐름은 `ready` → `init {config}` → `initialized`다. Done은 `complete {requestId,mime,width,height,bytes:ArrayBuffer}`를 보내며, 호스트의 수락 뒤 `ack {requestId}`, 이어 `closed {requestId}`가 온다. Cancel/Close는 `cancel {requestId}` → `ack` → `closed`다. 수락 실패는 `error {requestId,message}`로 보내며 작업을 보존한다. `ready` 이후 응답이 없거나 팝업 채널이 끊기면 열린 편집기에서 다시 시도하거나 직접 다운로드한다.

- 검증된 `ready.supportsRecovery === true`일 때만 `init` 최상위에 `recoveryKey`를 전달한다. 키는 URL·로그·PNG에 넣지 않는다. 키를 생략하면 항상 새 그림으로 시작한다.
- NyatiLake처럼 프로토콜을 직접 구현하는 호스트는 `ready.supportsRecentProjects === true`일 때 `init`에 `recoveryKey`와 별개의 `recentKey`를 함께 보낼 수 있다. 같은 형식의 무작위 키를 호스트의 계정·편집기·액션별로 한 번 발급해 다음 작업에도 재사용한다. URL이나 로그인 정보로 만들지 않는다.
- 미완료 작업이 없고 최근 작업이 있으면 편집기에서 새 그림 또는 최근 프로젝트의 복사본을 고른다. `choosing-project`부터 `project-chosen`까지 호스트는 초기화 제한 시간을 멈춘다. `initialized` 전에는 완료 명령을 보내지 않는다.
- `recentKey`를 받은 경우에만 마지막 작업 저장과 첨부 성공 확인을 모두 마친 프로젝트를 브라우저에 최대 두 개, 마지막 저장 후 30일간 보관한다. 공간이 부족하면 이전 완료본부터 줄인다. 첨부 성공이 브라우저 저장 성공까지 보장하지 않는다. 작업 바이트는 호스트로 전달하지 않는다.
- 검증된 `ready.supportsCanvasBackground === true`일 때만 `init.config.canvas.background`를 전달한다. 이전 편집기에는 SDK가 이 옵션을 보내지 않는다.
- `ready.supportsWebP === true`이면 `init.config.exportFormat: "webp"`로 무손실 WebP(단일 VP8L 청크)를 요청할 수 있다. 생략하면 PNG다. SDK에서 WebP를 명시했는데 편집기가 지원하지 않으면 `ready`가 거부된다. 인코더 오류도 PNG로 대체하지 않는다. `complete.filename`은 새 편집기에서 제공하며 SDK는 검증한 형식으로 파일명을 만든다. PNG 복사·다운로드와 NTDR 작업 파일은 이 옵션의 영향을 받지 않는다.
- `animation: true`는 `ready.supportsAnimatedWebP === true`도 필요하다. 타임라인의 모든 노출·밀리초 길이·반복 설정(무한 또는 1회)을 보존하며 어니언 스킨·커서·재생 오버레이는 포함하지 않는다. 파일은 `VP8X`, `ANIM`, 노출마다 전체 캔버스를 대체하는 `ANMF`/`VP8L`로 구성한다. 전체 프레임 면적 합계 6,400만 픽셀 또는 결과 96 MiB를 넘으면 실패하며 정지 이미지로 대체하지 않는다. 호스트는 더 작은 수신 한도를 설정할 수 있다. 지원하지 않는 편집기에 명시적으로 요청하면 SDK가 오류를 알린다. 정지 이미지를 허용하려면 호스트가 새 세션을 `animation` 없이 열어야 한다.
- 상단 통합 도구 모음을 직접 구현한 iframe 호스트는 검증된 `ready.supportsHostToolbar === true`를 받은 경우에만 `init.config.hostToolbar: true`를 보낸다. 편집기의 하단 통합 바와 그 공간이 함께 사라진다. 생략하거나 `false`이면 기존 바를 유지한다. SDK와 팝업은 이 옵션을 사용하지 않는다.
- `initialized.capabilities`를 확인한 뒤 같은 v1 메시지 형식으로 아래 명령을 보낸다. **닫기**와 작업 종료 확인은 호스트가 제공한다. 초기화 전, 완료 응답 대기 중, 확인 창이 열려 있거나 세션이 종료된 상태의 명령은 처리하지 않는다.
- 복구 세션에서 현재 `complete`의 `requestId`와 일치하는 `ack {requestId,attached:true}`만 저장본 정리를 시작한다. 실제 첨부가 끝났고 원래 초안에 붙은 것을 확인한 뒤에만 `attached:true`를 보낸다. 취소 ACK·오류·수신 확인에는 넣지 않는다. 호스트는 가급적 `closed`를 받은 뒤 편집기를 닫는다. 키를 보낸 세션의 Done 응답에 편집기는 최대 125초를 기다린다(SDK의 콜백 제한시간은 여전히 12초).

| 기능 | 메시지 `type` | 동작 |
| --- | --- | --- |
| `host-complete` | `request-complete` | 기존 완료 버튼과 같은 `complete` → `ack` → `closed` |
| `project-download` | `request-project-download` | 현재 작업을 NTDR로 내려받고 편집을 유지 |
| `png-download` | `request-png-download` | 합성 PNG를 내려받고 편집을 유지 |
| `png-copy` | `request-png-copy` | 편집기 안에 **PNG 복사**를 표시하고 사용자가 직접 누를 때 복사 |

애니메이션의 **완료**와 PNG 내려받기는 재생 중에도 선택해 둔 편집 프레임 한 장만 반환한다.
어니언 스킨, 포인터와 화면 안내는 포함하지 않는다. 모든 셀을 다시 편집하려면 **작업 파일**로
`.ntdr`를 내려받는다. 프레임 순서·시간과 편집 프레임 선택도 이 파일에 저장된다.

다운로드가 시작되지 않으면 편집기에 표시된 링크를 직접 누를 수 있다. 클립보드를 쓰는
cross-origin iframe에는 `allow="clipboard-write"`를 위임한다. 브라우저가 정책 또는
권한 때문에 PNG 쓰기를 막으면 복사되었다고 표시하지 않으며 PNG 내려받기를 이용할 수 있다.
내려받기와 복사는 완료·첨부·복구 삭제를 일으키지 않는다.
