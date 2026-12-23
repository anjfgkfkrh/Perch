# STATE
> 읽는 때: 지금 코드에 무엇이 있는지, 어느 파일이 무엇을 맡는지 알아야 할 때.

## 지금 있는 것
- Rust 전체 화면 TUI 앱 `perch`(옛 이름 `chatais`). Claude Code(`claude`)·Codex(`codex`)·Antigravity(`agy`) 하네스 세션을 채팅방 하나에서 양방향 프로토콜로 직접 연결·조작한다. 요구사항 `docs/specs/mvp.md` 1~7장, `docs/specs/rich-output.md`, `docs/specs/perch.md`(P0~P3), `docs/specs/ui-redesign.md`, `docs/specs/live-blocks.md`, `docs/specs/export.md` 구현, 동작 세부는 `docs/SPEC.md`.
- 하네스 연결: Claude `claude -p --input-format stream-json --output-format stream-json`(제어 프로토콜), Codex `codex app-server`(JSON-RPC), Antigravity `agy acp`(ACP). 참여자 세션마다 프로세스를 살려 두고 턴마다 다시 쓴다. 하단 포커스 박스(입력창·요청 카드·피커가 한 자리를 나눠 씀)와 ID 기반 요청 큐(권한·묶음 질문·복수 선택·거절 사유·AI끼리 전달 확인), 방별 간결 답변 설정 `/concise`, 하네스 명령 패스스루(`@이름 /명령`, `//명령`), `/attach`(대화형 하네스로 잠시 넘기기), 기존 하네스 세션 불러오기(`/add`, `/resume`), 첨부(파일 경로·클립보드 그림), 대화를 마크다운 파일로 저장하는 `/export`, 블록 모양 `box`·`plain`, 답 글 조각을 받아 기록 꼬리에 AI별로 그리는 실시간 블록이 있다.
- Rust 1.99.1(`rust-toolchain.toml`, clippy·rustfmt), 에디션 2024. 의존성: anyhow, base64, pulldown-cmark 0.13, ratatui 0.30.2(crossterm은 재노출로 씀), serde, serde_json, syntect 5(`regex-fancy`, C 빌드 없음), tokio, two-face 0.5(`syntect-fancy`), unicode-width.
- 검사: `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`. 실제 하네스를 부르는 테스트는 `#[ignore]`(`cargo test real_ -- --ignored --test-threads=1 --nocapture`, 결과 기록은 보관소 perch 단계 V1·V2, UI 단계 V1).
- 하네스 프로토콜 fixture: `tests/fixtures/{claude,codex,agy}/proto_*.jsonl`(실제 기록을 가린 것, 답 글 조각은 `proto_live_text.jsonl`), 세션 저장소 `store_*`. 옛 비대화형 출력 `stream_*`·`*.json`도 남아 있다.
- 데이터: `~/.perch/`(또는 `PERCH_HOME`) 아래 `projects/<폴더 키>/<방>/`의 `room.json`(기록·참여자·세션 ID·간결 답변 설정), `history.json`(입력 히스토리 200개), `attachments/`(첨부 그림), `settings.json`(블록 모양·표시 수준·테마), `themes/<이름>.json`(커스텀 테마). 방은 실행한 폴더에 속하고 하네스도 그 폴더에서 돈다(다른 폴더에서 만든 세션을 불러오면 그 세션 폴더 `session_dir`에서 돈다).
- 하단 UI 모양 기준: 사람이 준 미리보기 `docs/specs/ui-redesign-assets/perch_ui_preview.py`(상태바만 DECISIONS의 결정을 따름).
- 첫 화면 아이콘 원본: `assets/perch.svg`(`assets/make_logo.py`가 `src/ui/logo_data.rs`를 만듦), `assets/perch.png`.

## 파일
- `src/main.rs`: 인자(`perch [--resume] [방이름]`)를 `ui::Start`로 바꿔 `ui::run`.
- `src/config.rs`: 기본값(전달 제한 3, 자동 모드, 하네스 시간 초과 300초, 사용자 블록 너비 80%·AI 블록 너비 95%), 회사별 기본 이름·하네스 명령, Claude·Codex 모델 표, Antigravity 모델별 effort·대체 컨텍스트, 회사별 권한 모드 표(`CLAUDE_/CODEX_/AGY_PERMISSION_MODES`), 명령 표 `COMMANDS`, 안내문 `guidance`·`guidance_for`(수신 머리말 설명, 간결 지시는 설정이 켜졌을 때만), 압축 요청 문장.
- `src/settings.rs`: 앱 설정 `Settings { style: Box|Plain, tools: Off|On|All, theme }`(옛 `style` a·b·c와 `tools` true·false도 읽음).
- `src/text.rs`: 글자 폭·줄바꿈·말줄임 공용 함수(`render`·`markdown`이 함께 씀).
- `src/theme.rs`: 테마(내장 `dark`·`light`, `themes/<이름>.json` 커스텀, 목록, 구문 테마 고르기, 카드 색 `warning`·`info`·`success`).
- `src/parse.rs`: 맨 앞 `@태그`·`/명령`·`//패스스루` 해석, `find_tags`, U번호·AI번호 범위, `/send` 인자 나누기·묶기, `/copy` 원문.
- `src/room.rs`: 방 모델(참여자·사용자 번호와 AI 번호 카운터·전달 설정·방 기본 간결 설정 `concise`·기록·붙여넣기 토큰 번호 `last_input_token`), 메시지 종류(사용자·AI·시스템 알림), 참여자(세션 ID·권한 모드·`guidance_pending`·`concise`), 답에 붙는 그 외 출력 줄 `ToolLine`(`Tool`·`Commentary`·`Thinking`·`Status`).
- `src/render.rs`: 메시지 블록 `box`·`plain`(사용자 블록 오른쪽 정렬·받은 AI 표시, AI 블록 `render_ai`/`AiBlock`은 저장된 답과 진행 중 블록이 함께 씀, 블록 안 도구·중간 설명·사고·상태 줄), 시스템 알림 줄, 링크 표시 범위 `LinkMark` 위치 맞추기, `/export`와 함께 쓰는 받는 이 표기 `user_recipients`.
- `src/markdown/mod.rs`: AI 답 마크다운 → 서식 줄과 `file://` 링크 표시 범위(`LinkMark`). `code.rs`(코드 블록 배경·구문 색은 테마에서), `table.rs`(표, 인용 안 원문 표).
- `src/export.rs`: `/export`의 마크다운 내용 만들기 `markdown`(`Room`만 받는 순수 함수)과 파일 쓰기 `write`(덮어쓰지 않음, 기본 이름 번호 붙이기).
- `src/store.rs`: 방 저장·불러오기·목록, 첫 일반 메시지 때 방 폴더 만들기(그 전 첨부는 임시 폴더), 방별 히스토리·첨부 폴더, 설정 저장, 테마 폴더.
- `src/cli/mod.rs`: `Backend` 트레이트(`send`·`close`·`models`), `CliRequest`(권한 모드·첨부·안내문), `CliEvent`(답 글 조각 `TextDelta`·도구·중간 설명·사고·상태·요청·명령 목록), 요청·답 모델(`HarnessRequest`의 `questions`·`deny_text`, `Question`, `RequestAnswer::{Option, Reject, RejectWith, Answers}`, `QuestionAnswer`)과 공용 요청 함수 `prompt`, 첨부 변환 `attachment_inputs`, `CliBackend`(회사별 세션 표, Google 모델 목록 캐시), `CliError`, `supports_native_compact`.
- `src/cli/runner.rs`: 살아 있는 자식 프로세스 `LiveProcess`와 줄 단위 전송 `LineTransport`(테스트용 `MemoryTransport`).
- `src/cli/label.rs`: 도구 라벨(`이름(인자)`, `$ 명령`, 인자 60칸 말줄임)과 결과 요약.
- `src/cli/claude.rs`: Claude stream-json 양방향 어댑터(세션별 프로세스, 부분 메시지 `text_delta` 조각과 도구 앞 글의 중간 설명 전환, 권한(명령·파일 경로 detail, 거절 사유)·`AskUserQuestion`(묶음·설명·복수 선택), 제어 요청으로 모델·effort·권한 모드, 중단, 이미지 블록, 사고 요약).
- `src/cli/codex.rs`: Codex app-server 어댑터(스레드 시작·이어가기, `item/agentMessage/delta` 조각, 승인·묶음 질문 요청, `thread/compact/start`, `localImage`, `thread/tokenUsage/updated`).
- `src/cli/agy.rs`: Antigravity ACP 어댑터(`session/new`·`session/load`·`session/prompt`, `agent_message_chunk` 조각, 권한 요청(제목+`toolSummary` detail), 설정 옵션, `usage_update`, 모델 목록).
- `src/cli/sessions.rs`: 하네스 기존 세션 목록 `list_sessions`(Claude는 지금 폴더 저장소, Codex `thread/list`, Antigravity `session/list`).
- `src/cli/real_tests.rs`: 실제 세 하네스로 계약·첨부·직접 이어가기·세션 목록·Claude 묶음 질문·거절 사유를 확인하는 무시 표시 테스트.
- `src/engine.rs`, `src/engine/command.rs`: 대화 엔진(AI별 큐, 일반 대화 턴의 `TurnStart`·`Text`·`ToolStarted`·`ToolLine`·`TurnEnd` 이벤트, 전달 대상, 수신 머리말, AI끼리 전달, 모드·제한, ESC 취소, ID 기반 요청 큐 `requests`(하네스 요청과 전달 확인, 화면에는 `PendingView`), 패스스루, 안내문 붙이기, 간결 설정 알림, 저장·시스템 알림 저장, 오류 알림)과 명령 처리(`/attach`·`/resume`·`/perm`·`/concise`·`/export` 포함). `src/engine/tests.rs`는 가짜 백엔드 테스트.
- `src/commands.rs`: 명령 인자 검사와 `/who` 등 문구.
- `src/ui/mod.rs`: `run`·`run_room`(방 고르기 ↔ 채팅 반복)과 이벤트 루프(쌓인 엔진 이벤트를 최대 257개씩 처리한 뒤 그림), `/attach` 동안 화면 넘기기.
- `src/ui/chat.rs`: 채팅 화면 상태, 엔진 이벤트 처리, AI별 진행 중 블록 `LiveBlock`(기록 꼬리 갱신, 턴 끝 확정), 선택 복사 알림 진행 영역, 키 처리(Tab 포커스 전환), 아래쪽 영역 배치(입력창·카드·피커 중 하나), 요청 대기 배지, `/add`·`/resume` 피커 그리기, 프리필, `/style`·`/tools`·`/theme`.
- `src/ui/screen.rs`(대체 화면·마우스·키보드 향상·붙여넣기 켜고 끄기, 기록(`file://` 링크 OSC 8)·첫 화면 안내 그리기, 하단 포커스 박스·힌트 줄·선택지 공용 그리기), `scroll.rs`(고정 기록 + 진행 중 블록 꼬리 `replace_tail` 스크롤 버퍼·추종·`새 메시지 ↓`·드래그 선택), `keys.rs`(키 스레드, `Keys::pause`), `requests.rs`(요청 카드: 권한·질문·전달 확인, 단계 이동, 체크박스, 인라인 입력, 본문 스크롤), `harness_menu.rs`(하네스 명령 후보), `history.rs`(입력 히스토리), `input.rs`(여러 줄 입력창·토큰), `paste.rs`(붙여넣은 경로·긴 글 접기), `clipboard.rs`(OSC 5522·`wl-paste`·`xclip` 그림 읽기), `terminal_theme.rs`(OSC 11·`COLORFGBG` 감지), `tty.rs`(Unix 제어 터미널 직접 읽기), `logo.rs`·`logo_data.rs`(하프블록 아이콘), `status.rs`(상태바: 상태 점·모델·컨텍스트·방 설정), `palette.rs`(명령·인자·`@` 후보), `picker.rs`(`/add`·`/resume` 회사→새/기존 세션→모델→effort 단계, 머리 경로·설명 칸·힌트), `rooms.rs`(방 목록 박스).

## 알려진 문제
- `docs/KNOWN_ISSUES.md` K10(rich-output 요구사항 문서의 Antigravity 설명), K12(앱 방식 압축 뒤 이전 하네스 프로세스가 방 안에서 남음), K13(너비 15~29칸에서 작은 아이콘 대신 생략), K15(표 안 `file://` 링크에 OSC 8 없음), K16(복수 선택 질문에 돌아와 바꾸면 `[x]`와 `(선택됨)`이 어긋남), K17(보이는 줄이 없는 실패·취소 턴이 빈 AI 블록을 남김), K18(빈 응답 패스스루의 완료 알림이 그 턴 도구 블록보다 위에 붙음), K19(`/name` 뒤 기록의 첨부 경로가 옛 방 폴더를 가리킴).

## 진행
- 마지막으로 닫은 단계: export (2026-12-22) — 방의 대화를 마크다운 파일로 저장하는 `/export [--tools] [파일 경로]` 명령을 만든다(요구사항 전체)
