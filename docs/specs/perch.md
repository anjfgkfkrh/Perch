# perch (구 chatais) 통합 요구사항 및 설계 문서

작성일: 2026-12-16  
상태: 확정 — 단계별 구현 계획(`/agentflow:plan`) 진행 가능  
기준 코드/문서: `chatais v0.1.0` (`docs/SPEC.md`, `docs/STATE.md`, `docs/DECISIONS.md`, `docs/KNOWN_ISSUES.md`, `docs/specs/mvp.md`, `docs/specs/rich-output.md`)

---

## 1. 제품 방향성 재정립 (Why perch?)

### 1.1 기존 방향 (`chatais`) → 새로운 방향 (`perch`)
- **기존 (`chatais`)**: 여러 AI(Claude, Codex, Antigravity)를 하나의 터미널 채팅방에 모아 토론시키는 멀티 AI 채팅방.
- **새로운 방향 (`perch`)**: **여러 AI 하네스(Harness)의 세션을 하나의 통합 세션에서 직접 연결·조작하는 하네스 세션 브리지/오케스트레이터**.
  - 단순히 "질문하고 답 받는 채팅방"이 아니라, 사용자가 평소 쓰는 각 AI 하네스(`claude`, `codex`, `agy`)의 **실제 세션을 perch 안에서 직접 열고, 불러오고, 제어**한다.
  - **양방향 세션 호환**: perch에서 만든 세션을 개별 하네스 CLI에서 이어갈 수 있고, 개별 하네스에서 진행하던 기존 세션을 perch 세션으로 불러와 합류시킬 수 있다.
  - **하네스 자체 명령 무제한 사용**: 각 하네스가 제공하는 슬래시 명령, 스킬, 커스텀 명령 등을 perch의 제약 없이 사용할 수 있다.
  - **출력의 명확한 분리**: 하네스의 출력을 **최종 출력(Final Output)** 과 **그 외 출력(도구 호출, 중간 설명, 사고 과정, 상태 로그 등)** 으로 명확히 구분해 수집·표시·전달한다.

### 1.2 브랜딩 및 경로 전환
- 프로젝트/바이너리 이름: `chatais` → `perch`
- 데이터 디렉터리: `~/.perch/` (환경 변수 `PERCH_HOME`). 기존 `~/.chatais/` 데이터는 마이그레이션하지 않고 **새로 시작**한다. (확정)
- 첫 화면(방/세션 목록) 브랜딩: `image-1.png` / `assets/perch.svg` 기반의 횃대(perch) 위 두 마리 새 아이콘 표시.

---

## 2. 사전 확인 항목 조사 결과 (현행 코드·CLI 기준)

새 요구사항을 설계하기 전, 현행 코드와 세 하네스 CLI(`claude`, `codex`, `agy`)를 기준으로 확인한 결과다.

### 2.1 색 테마 커스텀 가능 여부 및 `/theme` + 터미널 모드 자동 선택
- **현행 상태**: **커스텀 불가 (하드코딩)**.
  - `src/render.rs`: 사용자 팔레트(`USER_PALETTE`) 및 AI 팔레트 3종(`AI_PALETTES`)이 `const`로 고정.
  - `src/markdown/code.rs`: 코드 블록 배경(`Rgb(30, 30, 30)`)과 구문 하이라이트 테마(`Base16OceanDark`)가 고정.
  - `src/markdown/mod.rs`: 인라인 코드 색(`Rgb(229, 192, 123)`) 고정.
  - `src/ui/screen.rs`: 입력창 테두리(`Color::DarkGray`) 고정.
- **구현 가능성**: **가능**.
  - `two-face` 크레이트는 이미 다수의 다크/라이트 구문 테마(`Base16OceanDark`/`Light`, `SolarizedDark`/`Light`, `InspiredGithub`, `Catppuccin*` 등)를 내장하며, `syntect`는 커스텀 `.tmTheme` 파일 로드도 지원한다.
  - **터미널 라이트/다크 모드 자동 감지**: 앱 시작 시 raw mode에서 OSC 11(`\x1b]11;?\x07`)으로 터미널 배경색을 질의해 휘도(luminance)로 다크/라이트를 판별할 수 있다(Ghostty·Kitty·WezTerm·Alacritty·iTerm2 지원, 실패 시 `COLORFGBG` 환경 변수 폴백).
  - `~/.perch/themes/<이름>.json` 형식의 커스텀 테마 + `/theme [auto|<테마명>|list]` 명령으로 즉시 적용 및 저장 가능.

### 2.2 코드 블록 배경색이 검은색인 이유
- `src/markdown/code.rs:13`에 `const BACKGROUND: Color = Color::Rgb(30, 30, 30);`이 하드코딩되어 있고, 구문 테마로 다크 전용인 `Base16OceanDark`를 고정 사용하기 때문이다.
- 당시 설계 이유(`docs/DECISIONS.md`):
  1. B 모양(배경색 말풍선) 안에서 코드 영역이 말풍선 배경(`Rgb(62,40,30)` 등)과 시각적으로 구분되도록 어두운 배경을 강제함.
  2. 라이트 테마 터미널에서도 `Base16OceanDark`의 밝은 글자색이 읽히도록 A·C 모양에서도 배경색과 테마 전경색을 강제로 덮어씀.
- **해결**: 테마 시스템 도입 시 다크/라이트 테마에 맞춰 코드 블록 배경색과 구문 테마를 함께 전환한다.

### 2.3 perch(chatais) 방식으로 연 세션을 하네스에서 직접 이어갈 수 있는지
- **결론: 세 하네스 모두 표준 세션 저장소를 쓰므로 이어가기 가능.** 단, 초기 안내문 주입 방식은 개선이 필요하다.

| 하네스 | perch 실행 방식 | 하네스 직접 이어가기 명령 | 세션 저장 위치 | 주의점 |
|---|---|---|---|---|
| **Claude Code** | `claude -p ... --resume <session_id>` | 같은 폴더에서 `claude --resume <session_id>` (또는 `claude -r`) | `~/.claude/projects/<폴더키>/<id>.jsonl` | 현재 첫 턴에 `--system-prompt`로 채팅방 안내문을 넘김. 하네스 고유 시스템 프롬프트를 덮어쓰지 않도록 `--append-system-prompt` 전환 또는 안내문 최소화 검토 필요 |
| **Codex** | `codex exec ...` / `codex exec resume <thread_id>` | `codex resume <thread_id>` | `~/.codex/sessions/YYYY/MM/DD/rollout-*-<id>.jsonl` (`CODEX_HOME` 반영 필요, K4) | 첫 메시지에 채팅방 안내문이 프롬프트 앞부분에 합쳐져 저장됨 |
| **Antigravity** | `agy -p ... --conversation <conversation_id>` | `agy --conversation <id>` (또는 `agy -r <id>`, `agy --resume <id>`) | `agy conversations list`로 관리되는 로컬 저장소 | 첫 메시지에 채팅방 안내문이 프롬프트 앞부분에 합쳐져 저장됨 |

- **역방향 (하네스 기존 세션 → perch 불러오기)**:
  - Claude Code: `~/.claude/projects/<폴더키>/*.jsonl` 목록 조회.
  - Codex: `$CODEX_HOME/sessions/` 또는 `~/.codex/sessions/`에서 현재 `cwd`와 일치하는 rollout 파일 조회.
  - Antigravity: `agy conversations list` 결과 파싱.
  - 세 하네스 모두 기존 세션 ID를 perch 참여자에 바인딩해 바로 이어갈 수 있다.

### 2.4 하네스 자체 명령어 사용 방법
- **현행 한계**:
  1. `src/parse.rs`가 맨 앞 `/` 입력을 무조건 perch 공용 명령으로 해석하고, `COMMANDS`에 없으면 `아직 없는 명령`으로 차단한다.
  2. 현재 `@claude /명령`처럼 태그 뒤에 `/`를 쓰면 `@claude`를 떼고 `/명령`이 원문 그대로 넘어가긴 하지만, 비대화형 실행(`-p`, `exec`)에서는 하네스마다 지원 범위가 다르다:
     - **Claude Code (`-p`)**: `/compact` 및 프롬프트 확장형 스킬·커스텀 슬래시 명령은 동작하나, 대화형 TUI 메뉴(`/mcp`, `/permissions`, `/config` 등)는 동작하지 않음.
     - **Antigravity (`-p`)**: `--disable-slash-commands`를 주지 않으면 슬래시 명령과 스킬 확장을 print 모드에서 지원함.
     - **Codex (`exec`)**: `/compact` 같은 슬래시 명령이 명령으로 해석되지 않고 일반 사용자 텍스트로 모델에 전달됨(mvp 6.4 확인).
- **제안하는 이중 구조**:
  1. **패스스루(Pass-through) 실행** (비대화형 지원 명령용):
     - `@이름 /하네스명령 [인자]` 또는 `//하네스명령` 문법으로 perch 명령 파서를 우회해 대상 하네스에 원문 그대로 전달.
     - perch에 없는 `/명령` 입력 시 차단하지 않고 대상 하네스 전달 여부를 안내하거나(또는 단일 참여자일 때 바로 전달) 정책을 명확히 함.
  2. **대화형 직접 연결 (`/attach @이름`)** (TUI 전용 명령·Codex 슬래시 명령 등 완전 무제한 사용용):
     - perch 화면을 일시 정지(raw mode 해제)하고 해당 참여자의 세션을 **실제 하네스 대화형 CLI**(`claude --resume <id>`, `codex resume <id>`, `agy --conversation <id>`)로 포그라운드 실행한다.
     - 사용자가 하네스 자체 명령과 인터랙티브 UI를 제한 없이 사용한 뒤 종료하면 perch 화면과 세션으로 즉시 복귀한다(같은 세션 ID 유지).

### 2.5 메시지 전달 명령어가 `/fwd`인 이유 → `/send`로 변경 확정
- `docs/specs/mvp.md` 5.5절에서 유래한 **forward(전달/넘기기)** 의 3글자 축약어였다.
- 기본 원칙상 AI 답변이 다른 AI에게 자동 공유되지 않으므로, 특정 번호의 과거 메시지(`1 5~7`)를 선택해 다른 AI에게 포워딩한다는 의미로 채택되었다.
- `perch`에서는 더 직관적인 **`/send`** 로 이름을 변경한다. (확정)

---

## 3. 현행 기능 및 아키텍처 기준선 (Baseline)

현재 `chatais`에 이미 구현되어 동작하는 기능과 구조다. 아래 4장의 우선순위 요구사항은 이 기준선 위에 **덮어쓰거나(Override) 확장(Extend)** 한다.

### 3.1 아키텍처 개요
- **언어/스택**: Rust (Edition 2024, 1.99.1), `ratatui 0.30.2` (`scrolling-regions`), `tokio`, `pulldown-cmark 0.13`, `syntect 5` + `two-face 0.5`, `serde`/`serde_json`, `unicode-width`, `base64`.
- **모듈 구성**:
  - `src/cli/{mod,runner,label,claude,codex,agy}.rs`: 비대화형 CLI 실행(`run_lines`, stdin 닫기, 300초 타임아웃), JSONL 실시간 이벤트 파싱, 컨텍스트 계산.
  - `src/engine.rs`, `src/engine/command.rs`: 참여자별 순차 큐, `@태그` 라우팅, AI끼리 전달(모드/제한), ESC 취소, 이어가기 실패 복구.
  - `src/room.rs`, `src/store.rs`: 방/참여자/메시지/도구줄 모델, 폴더별 프로젝트 저장(`projects/<폴더키>/<방>/room.json`), 앱 설정(`settings.json`).
  - `src/render.rs`, `src/markdown/{mod,code,table}.rs`: 블록 A/B/C 렌더링, AI 답 마크다운·코드 하이라이트·표 렌더링.
  - `src/ui/{mod,screen,input,palette,picker,rooms,status}.rs`: Inline viewport TUI(하단 13줄), 입력창, 명령/인자 자동완성, `/add` 선택기, 시작 방 목록, 상태 줄.

### 3.2 현행 구현 기능 요약 (유지 및 개편 대상 표시)
| 영역 | 현행 동작 | 개편 방향 |
|---|---|---|
| **실행/방 관리** | `chatais [방이름]`, 작업 폴더별 방 목록, 자동 이름 생성 + `/name` | **확장**: `perch` 리브랜딩, 첫 화면 아이콘, `/resume`으로 방/하네스 세션 통합 불러오기 |
| **참여자/세션** | `/add`(회사→모델→effort 새 세션만), `/kick`, `/who`, `/rename`, `/model`, `/effort`, `/clear` | **덮어쓰기(P0)**: 새 세션 생성 + **기존 하네스 세션 불러오기**, 양방향 세션 호환, 안내문 주입 개선 |
| **메시지 전달** | 기본 전원 전송, 맨 앞 `@이름` 지정, `/fwd <번호> @이름 [코멘트]`, AI끼리 `@태그` 전달(`/mode auto\|confirm`, `/limit <n>\|off`) | **확장(P1)**: 사용자 번호 별도 관리, 수신 AI 표시, 이전 `@` 태그 유지 옵션, `/fwd` 명칭 검토 |
| **하네스 명령** | `/compact`만 자체 압축(Claude·Antigravity) / 요약 압축(Codex) 지원. 그 외 `/`는 차단 | **덮어쓰기(P0)**: 하네스 자체 명령 패스스루 + `/attach @이름` 대화형 직접 조작 |
| **출력 분리** | AI 최종 답(마크다운·코드·표) + 도구 줄/Codex commentary(`/tools on\|off`, `room.json` 저장) | **덮어쓰기(P0)**: 출력 분류를 **최종 출력** vs **그 외(도구·사고·중간설명·상태)** 로 일관 모델링 |
| **UI / 테마** | Inline 13줄, 블록 `/style a\|b\|c`, 고정 다크 팔레트/검은 코드 배경, `/copy`(OSC 52) | **덮어쓰기(P1~P2)**: 커스텀 테마 + `/theme`(터미널 모드 자동 감지), 리사이즈 재그리기, 스크롤 시 입력창 추종, 첫 화면 아이콘 |
| **입력 경험** | 단일 줄 `InputLine`, ESC 취소, Ctrl+C/D 종료, `/`·`@` 자동완성 | **확장(P1~P2)**: 이전 입력 히스토리 스택, `Shift+Enter` 줄바꿈, 이미지/파일 붙여넣기 |

---

## 4. 우선순위별 통합 요구사항 (Prioritized Requirements)

우선순위는 **P0(핵심 방향성 전환) → P1(핵심 사용성·세션·표시) → P2(입력·UI 고도화) → P3(기존 알려진 문제 해소 및 후속)** 순서로 정의한다.

---

### [P0] 핵심 방향성: 하네스 세션 직접 연결·조작

#### P0-1. 멀티 하네스 세션 생성 및 기존 세션 불러오기 (`/resume`, `/add`)
- **기존 세션 불러오기**:
  - perch 세션 안에서 각 하네스(`claude`, `codex`, `agy`)가 현재 작업 폴더(또는 전체)에 저장해 둔 **기존 세션을 목록으로 조회해 참여자로 연결**할 수 있다.
  - `/add` 선택기에서 `[새 세션 시작]` 또는 `[기존 세션 불러오기]`를 선택하거나, `/resume` 명령으로 바로 불러온다.
- **`/resume` 명령** (신규):
  - perch 방(세션) 목록으로 돌아가 다른 perch 세션을 열거나, `/resume <하네스|@이름>`으로 특정 하네스의 기존 세션을 현재 방에 연결/교체한다.
  - 실행 인자 지원(예: `perch --resume` 또는 `perch <세션명>`).
- **양방향 세션 호환성 보장**:
  - perch에서 생성한 세션 ID를 `/who` 또는 세션 정보에서 확인/복사할 수 있어, 필요 시 터미널에서 해당 하네스로 직접 이어갈 수 있다.
  - Claude Code 새 세션의 시스템 프롬프트 주입은 하네스 기본 지침을 덮어쓰지 않도록 `--append-system-prompt` 사용(또는 채팅방 안내문 on/off 옵션화)을 검토한다.
  - Codex·Antigravity도 하네스에서 다시 열었을 때 대화 맥락이 오염되지 않도록 안내문 주입을 최소화하거나 선택 가능하게 한다.

#### P0-2. 양방향 프로토콜 기반 백엔드, 권한 요청·선택지 UI 및 하네스 자체 명령
- **양방향 구조화 프로토콜 연동 (권한 요청·선택지·자체 명령의 기반)**:
  - 현행 턴마다 비대화형(`-p`/`exec`, stdin 닫힘) 실행 방식에서는 턴 도중 권한 승인이나 선택지 응답을 주고받을 수 없다.
  - 각 하네스의 stdio 양방향 프로토콜로 백엔드를 전환한다:
    - **Claude Code**: `--input-format stream-json --output-format stream-json` (+ control/permission protocol)
    - **Codex**: `codex app-server` (stdio JSON-RPC 2.0)
    - **Antigravity**: `agy acp` (Agent Client Protocol, stdio JSON-RPC)
- **권한 요청 및 선택지 UI 연결**:
  - 하네스가 도구 실행 권한 승인(허용/항상 허용/거절 등)이나 사용자 선택지 질문(`AskUserQuestion` 등)을 요청하면, perch 하단 영역에 `[참여자] 요청 내용 + 선택지` UI를 띄우고 사용자 응답을 해당 하네스 stdin으로 반환해 턴을 이어간다.
  - 여러 AI가 동시에 요청하면 **요청 대기열(Queue)** 로 쌓아 순서대로 처리한다.
- **하네스 자체 명령어 무제한 사용 (양방향 프로토콜 기준)**:
  - **명령/스킬 자동 발견 & 패스스루**: 프로토콜이 알려주는 하네스별 슬래시 명령·스킬 목록(Claude `init.slash_commands`, ACP `available_commands_update` 등)을 `@이름 /` 자동완성에 연동하고, `@이름 /명령 [인자]` 또는 `//명령`으로 원문 전달한다. 실행 중 발생하는 권한 요청·선택지 질문도 perch 안에서 완결한다.
  - **세션 제어 RPC화**: `/compact`, 모드 전환(`plan`/`auto`/`accept-edits`), 모델/effort 변경, 세션 목록/로드를 각 하네스 프로토콜의 네이티브 명령으로 처리한다.
  - **TUI 전용 명령 탈출구 (`/attach @이름`)**: 프로토콜에 없는 TUI 전용 화면(`/login`, `/config`, `/mcp` 설정 마법사 등)은 perch 화면을 일시 정지하고 해당 세션 ID로 실제 하네스 대화형 CLI를 포그라운드 실행했다가 종료 시 복귀한다.

#### P0-3. 하네스 출력의 이중 분리 (최종 출력 vs 그 외)
- 하네스에서 들어오는 모든 출력을 데이터 모델과 UI 양쪽에서 명확히 두 범주로 분리한다:
  1. **최종 출력 (Final Output)**:
     - 사용자에게 전달되는 완성된 응답 본문(Claude `result`, Codex `phase: "final_answer"`, Antigravity `result.response`).
     - 마크다운/코드/표 서식 렌더링, `/fwd`·`/copy`·AI끼리 `@태그` 전달의 대상.
  2. **그 외 출력 (Non-final / Trace Output)**:
     - 도구 호출 시작·끝·결과 요약(`Tool`), 중간 설명(`Commentary`), 사고 과정(`Thinking`, 선택 표시), 하네스 상태/시스템 이벤트(`Status`).
     - 실시간 진행 영역에 표시하고, 완료 후 기록 영역에 보조 줄로 분리 표시(`/tools` 또는 출력 토글 명령으로 표시 수준 제어).
     - 다른 AI에게 전달(`/fwd`, AI끼리 `@태그`)할 때는 기본적으로 **최종 출력만** 전달한다.

---

### [P1] 핵심 사용성: 메시지 번호·수신 표시·테마·화면 안정성

#### P1-1. 사용자 채팅 번호 별도 관리 (`U` 분리, 확정)
- **현행**: 사용자 메시지와 AI 답변이 하나의 카운터(`#1, #2, #3...`)를 공유한다.
- **변경**: 사용자 채팅 번호를 **`U` 접두어(`U1, U2, ...`)** 로 AI 답변 번호(`#1, #2, ...`)와 별도 관리한다.
- `/send` (구 `/fwd`)와 `/copy`에서 사용자 번호(`U1`, `U1~U3`)와 AI 번호(`1`, `3~5`)를 모두 지정할 수 있다.

#### P1-2. 사용자 입력 수신 AI 표시 (사용자 화면 & 받은 AI)
- **사용자 화면 표시**:
  - `MessageKind::User`에는 이미 `targets: Vec<u32>`가 저장되어 있으나 현재 렌더링(`src/render.rs:70`)에서는 `#3 나`만 표시하고 있다.
  - 사용자 메시지 머리줄에 실제로 전송된 대상 AI 목록을 표시한다.
    - 예: 전원 전송 시 `#U3 나 → 전원 (claude, gpt, gemini)` 또는 `#U3 나 → @claude, @gpt`.
- **받은 AI 측 표시(메타 정보)**:
  - 메시지가 여러 AI에게 함께 전송된 경우, 메시지를 받은 AI도 "이 입력이 누구누구에게 함께 전달되었는지" 알 수 있도록 컨텍스트 머리말(예: `[수신: claude, gpt]` — 선택적)을 붙일지 결정한다.

#### P1-3. 색 테마 커스텀 및 `/theme` (터미널 모드 자동 선택)
- **커스텀 테마 파일**: `~/.perch/themes/<이름>.json` (사용자/AI 팔레트, 코드 블록 배경·구문 테마, 인라인 코드, UI 테두리, 상태 줄, 보조 출력 색).
- **내장 프리셋**: 최소 `dark` / `light` 기본 테마 제공(라이트 테마에서는 코드 블록 배경도 밝은 톤 + 라이트 구문 테마 예: `Base16OceanLight` / `InspiredGithub` 적용하여 검은 코드 배경 문제 해결).
- **터미널 모드 자동 감지**:
  - 시작 시 OSC 11 배경색 질의(폴백: `COLORFGBG`)로 터미널의 다크/라이트 모드를 자동 판별한다.
  - `/theme auto` 설정 시 다크/라이트 모드에 대응하는 기본(또는 사용자 지정) 테마를 자동 적용한다.
- **`/theme` 명령**:
  - `/theme auto` — 터미널 모드에 따라 자동 선택.
  - `/theme <이름>` — 내장 또는 커스텀 테마 즉시 적용, `settings.json` 저장, 화면 즉시 다시 그리기.
  - `/theme list` (또는 `/theme` 인자 없이) — 사용 가능한 테마 목록 및 현재 적용 테마 표시.

#### P1-4. 터미널 크기 변경 감지 및 다시 그리기 (Resize)
- **현행**: `src/ui/mod.rs` 이벤트 루프가 `TerminalEvent::Key`만 처리하고 `TerminalEvent::Resize(w, h)`를 무시한다.
- **변경**:
  - `TerminalEvent::Resize` 이벤트를 감지해(디바운스 적용) 현재 터미널 너비·높이에 맞춰 입력창·상태 줄·진행 영역을 갱신하고, 표시 중인 대화 기록을 새 너비에 맞춰 다시 그린다.

#### P1-5. 하단 채팅창 스크롤 추종 — 전체 화면 TUI 전환 (확정)
- **현행 한계**: Ratatui `Viewport::Inline` 방식은 터미널 네이티브 스크롤백을 쓰므로, 위로 스크롤하면 하단 입력창이 화면 밖으로 사라진다.
- **변경**: **전체 화면 TUI (Alternate Screen + 앱 자체 스크롤 버퍼)** 로 전환한다.
  - 상단 대화 기록 영역은 마우스 휠 / `PageUp`·`PageDown` / 스크롤 단축키로 자유롭게 스크롤하고, 하단 입력창·진행 영역·상태 줄은 항상 화면 바닥에 고정된다.
  - 새 메시지가 도착할 때 바닥에 있으면 자동 추종하고, 위로 스크롤해 읽는 중이면 현재 위치를 유지하며 "새 메시지 ↓" 표시를 띄운다.
  - 전체 화면 전환으로 터미널 네이티브 드래그 복사가 제한되는 부분은 `/copy` 및 필요 시 마우스 선택/복사 보조 기능으로 보완한다.

---

### [P2] 입력 경험 및 시각적 완성도

#### P2-1. 이전 입력 스택 (입력 히스토리)
- 사용자가 보낸 이전 입력(일반 메시지·명령 포함)을 스택/히스토리로 보관한다.
- 자동완성 목록이 닫혀 있고 커서가 첫 줄(또는 단일 줄)일 때 `↑` / `↓` 키로 이전 입력을 탐색·복원한다.
- 탐색 중 작성하던 현재 초안(draft)은 임시 보관해 `↓`로 돌아왔을 때 잃지 않는다.
- 방(세션)별 또는 전역 히스토리 영속 저장(예: 최근 N개) 여부 선택.

#### P2-2. `Shift + Enter` 줄바꿈 (멀티라인 입력창)
- **현행**: `InputLine`이 단일 줄(`String`)이며 `Enter`만 제출, `Shift+Enter` 미지원.
- **변경**:
  - `Shift + Enter` (및 터미널 미지원 시 폴백: `Alt+Enter` 또는 `Ctrl+J`)로 입력창 내 줄바꿈 삽입.
  - Kitty keyboard protocol(`PushKeyboardEnhancementFlags`)을 지원 터미널(Ghostty 등)에서 활성화해 `Shift+Enter`를 `Enter`와 정확히 구분한다.
  - 입력창 높이를 내용 줄 수에 따라 동적으로 확장(최대 높이 제한 + 내부 스크롤)한다.

#### P2-3. 이전 대화에 붙인 `@` 태그 유지 (자동 프리필, 확정)
- 사용자가 `@claude @gpt 질문...`처럼 특정 AI를 태그해 전송하면, 다음 입력을 시작할 때 **입력창에 직전 `@claude @gpt ` 태그를 자동으로 미리 채워 둔다(프리필)**.
- 전원에게 보내고 싶거나 대상을 바꾸고 싶을 때는 `Backspace`나 `ESC`(입력 비우기)로 바로 지우고 입력한다.
- 태그 없이 전원에게 보낸 뒤에는 프리필하지 않는다.

#### P2-4. 이미지 및 파일 붙여넣기 허용
- 채팅 입력창에 **파일 경로 드래그&드롭 / 붙여넣기** 및 **클립보드 이미지 붙여넣기**(예: `Ctrl+V` 또는 Bracketed Paste)를 허용한다.
- 동작 흐름:
  1. `EnableBracketedPaste` 활성화하여 여러 줄 텍스트나 파일 경로 붙여넣기를 한 번에 처리.
  2. 클립보드에 이미지가 있으면 임시/세션 첨부 폴더(`~/.perch/projects/<폴더키>/<방>/attachments/`)에 PNG로 저장하고 입력창에 첨부 토큰(예: `[image #1]`)으로 표시.
  3. 각 하네스 CLI에 파일/이미지 경로를 전달(Claude·Codex·Antigravity가 파일을 읽을 수 있는 형식/옵션 또는 경로 참조로 전달).

#### P2-5. 첫 화면에 `image-1.png` 아이콘 그려넣기
- 앱 시작 화면(세션/방 목록 또는 빈 세션 웰컴 화면) 상단에 `image-1.png` (및 `assets/perch.svg` 색상 참조: 횃대 위 두 마리 새) 아이콘을 터미널 아트로 렌더링한다.
- 렌더링 방식:
  - 유니코드 하프블록(`▀`, `▄`, `█`) + ANSI 24-bit TrueColor(테마 색상 연동)로 픽셀 아트를 선명하게 그려 모든 터미널에서 깨지지 않게 표시(선택적으로 Kitty graphics protocol 지원 터미널에서 고해상도 표시 가능).
  - 터미널 높이가 좁으면 아이콘을 자동으로 축소하거나 생략해 목록 조작을 방해하지 않는다.

---

### [P3] 현행 알려진 문제(Known Issues) 및 기술 부채 정리
기존 `docs/KNOWN_ISSUES.md`의 항목 중 새 방향성과 맞물리는 항목을 함께 해소한다:
- **K2**: Claude `is_error: true` 응답 시 `result` 오류 문구를 버리지 않고 그대로 표시(로그인 만료·한도 초과 원인 노출).
- **K3**: 모델 목록 로딩/실패 중에도 `Enter` 제출이 막히지 않도록 개선.
- **K4 & K7**: `CODEX_HOME` 환경 변수 지원 및 Codex 최대 컨텍스트 표 값 보정(기존 세션 탐색과 직결).
- **K5**: Google 모델 목록 조회(`agy models`)를 엔진 루프 밖 비동기 처리로 이동.
- **K6**: effort 미지원 모델 상태 줄 표기를 `?` → `-`로 통일.
- **K8**: AI 4명 이상 동시 응답 시 진행 영역에서 도구 실행 중인 AI를 우선 표시.
- **K9**: 인용(`>`) 안 표가 원문으로 떨어질 때 `>` 중복 제거.
- **K11**: Claude `Read` 결과 요약 줄 수 계산 시 끝 빈 줄 보정.
- **DECISIONS 후속**: 시스템 알림의 `room.json` 저장(다시 그리기/재오픈 시 유지).

---

## 5. 확정된 설계 결정 (2026-12-16)

1. **하단 채팅창 스크롤 추종**: 전체 화면 TUI (Alternate Screen + 앱 자체 스크롤).
2. **사용자 채팅 번호 형식**: `U1, U2, ...`로 AI 번호(`#1, #2, ...`)와 분리.
3. **이전 `@` 태그 유지 방식**: 전송 후 입력창에 직전 `@태그 ` 자동 프리필.
4. **메시지 전달 명령 이름**: `/fwd` → `/send`로 변경.
5. **기존 `~/.chatais/` 데이터**: 마이그레이션 없이 `~/.perch/`로 새로 시작.
6. **양방향 프로토콜 전환 시점 (안 A 확정)**: P0부터 각 하네스의 양방향 프로토콜(`claude stream-json`, `codex app-server`, `agy acp`)로 백엔드를 전환해 권한 요청·선택지 UI·하네스 명령 자동 발견 및 패스스루를 구축하고, TUI 전용 설정 화면(`/login`, `/config`, `/mcp` 등)만 `/attach @이름`으로 보완한다.
