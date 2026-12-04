---
title: NyatiDraw 사용 안내
description: 게임 폴더의 PNG를 고치고, 레이어를 남겨 다음 작업에 이어 쓰는 방법.
prev: false
---

게임에 넣을 임시 그림 한 장이 필요하다면, Windows에서 그 PNG를 NyatiDraw로 열어 바로 그리세요. 저장하면 게임이 읽는 PNG와 다음에 레이어를 편집할 `.ntdr` 원본이 같은 폴더에 남습니다. 러프를 선화나 프레임 애니메이션으로 발전시킬 때도 원본에서 이어갈 수 있습니다.

파일 없이 낙서를 시작할 수도 있습니다. [웹 편집기](/nyatidraw/draw/)에서는 브라우저가 마지막으로 저장한 작업을 다시 열고, 보관할 원본은 직접 내려받습니다.

## 처음 오셨나요?

- [처음 그리기](guide/start/): 새 그림, 도구 선택, 그림 이동과 화면 이동.
- [펜과 손가락](guide/input/): 입력 모드, 팜 리젝션, 앱 필압 설정.
- [저장과 PNG 공유](guide/save/): 편집 가능한 원본과 다른 앱에 전달할 이미지.

## 다른 웹사이트에서 사용하기

- [작성창 옆에 그리기 버튼](integration/userscript/): 유저스크립트로 사이트마다 버튼 위치를 지정합니다.
- [웹 편집기 SDK](integration/embedding/): 자신이 만드는 사이트에서 iframe이나 팝업으로 PNG 또는 무손실 WebP를 받습니다.

:::caution[아직 알파입니다]
중요한 그림은 NTDR 원본을 따로 보관하세요. 브라우저 복구 데이터만을 백업으로 믿지 마세요.
데스크톱과 웹은 UI와 편집 코어를 공유하지만, 모든 플랫폼·펜 기기에서 동일하게 검증된 것은 아닙니다.
:::

## 문제를 발견했다면

[GitHub 이슈](https://github.com/nyabia/nyatidraw/issues)에 OS·브라우저·앱 버전과
재현 순서를 알려주세요. 공개 이슈에 개인 작품이나 계정 정보를 첨부할 필요는 없습니다.

[변경 내역과 Windows 다운로드](https://github.com/nyabia/nyatidraw/releases) ·
[개발 설계·검증 기록](https://github.com/nyabia/nyatidraw/blob/main/docs/README.md)
