<p align="center">
  <img src="assets/perch.png" alt="perch logo" width="240" />
</p>

<h1 align="center">perch</h1>

<p align="center">
  <strong>Claude Code · Codex · Antigravity를 터미널 채팅방 하나에 모아 함께 토론하는 앱</strong>
</p>

<p align="center">
  <img src="assets/demo.png" alt="perch 실행 예시 화면" width="840" />
</p>

---

## 한눈에 보기

여러 AI에게 같은 질문을 번갈아 복붙할 필요 없이, **하나의 터미널 채팅방**에서 여러 AI를 불러 동시에 질문하고 서로 의견을 주고받게 할 수 있습니다.

- **API 키가 필요 없습니다**: 이미 로그인해 둔 각 AI CLI(`claude`, `codex`, `agy`)의 구독 계정을 그대로 사용합니다.
- **AI끼리 알아서 토론합니다**: AI가 답변 중에 `@gpt`, `@gemini`처럼 다른 AI를 언급하면 그 답변이 자동으로 전달됩니다.
- **내 프로젝트 폴더에서 바로 씁니다**: 실행한 폴더를 작업 폴더로 사용하므로 AI가 코드를 직접 보고, 평소 쓰던 설정(`CLAUDE.md`, MCP 등)도 그대로 유지됩니다.
- **깔끔한 전체 화면 터미널 UI**: 마우스 휠·`PageUp`/`PageDown` 스크롤, 드래그 복사, 다크/라이트 테마 자동 감지를 지원합니다.

---

## 빠른 시작

### 1. 준비물

- **Linux 또는 macOS 터미널** (Ghostty 등 OSC 52를 지원하면 `/copy` 클립보드 복사도 동작합니다)
- **사용할 AI의 CLI** (아래 중 **쓰고 싶은 AI만** 설치하고 로그인해 두면 됩니다)

| 회사 | 서비스 | 명령어 | 로그인 확인 |
|---|---|---|---|
| Anthropic | Claude Code | `claude` | `claude -p "hi"` |
| OpenAI | Codex | `codex` | `codex exec --skip-git-repo-check "hi"` |
| Google | Antigravity | `agy` | `agy models` |

### 2. 설치

#### 방법 A: 최신 릴리스 바이너리 받기 (권장)

[최신 릴리스 페이지](https://github.com/anjfgkfkrh/Perch/releases/latest)에서 OS에 맞는 압축 파일을 받거나 아래 명령으로 바로 설치할 수 있습니다. (체크섬 검증용 `SHA256SUMS.txt` 함께 제공)

**Linux (x86_64)**

```sh
curl -fsSLO https://github.com/anjfgkfkrh/Perch/releases/latest/download/perch-linux-x86_64.tar.gz
tar -xzf perch-linux-x86_64.tar.gz
install -Dm755 perch-linux-x86_64/perch ~/.local/bin/perch
```

**macOS (Apple Silicon / arm64)**

```sh
curl -fsSLO https://github.com/anjfgkfkrh/Perch/releases/latest/download/perch-macos-arm64.tar.gz
tar -xzf perch-macos-arm64.tar.gz
mkdir -p ~/.local/bin && install -m 755 perch-macos-arm64/perch ~/.local/bin/perch
```

> `~/.local/bin`이 `PATH`에 없다면 셸 설정(`~/.bashrc`, `~/.zshrc` 등)에 `export PATH="$HOME/.local/bin:$PATH"`를 추가하세요. macOS에서 보안 경고가 뜨면 `xattr -d com.apple.quarantine ~/.local/bin/perch`를 실행하면 됩니다.

#### 방법 B: 소스에서 직접 빌드

[rustup](https://rustup.rs)이 설치되어 있으면 `rust-toolchain.toml`에 따라 필요한 Rust 툴체인이 자동으로 설치됩니다.

```sh
git clone https://github.com/anjfgkfkrh/Perch.git perch
cd perch
cargo install --path .     # ~/.cargo/bin/perch 로 설치
```

> 설치하지 않고 바로 실행해 보려면 `cargo run --release`를 사용하세요.

### 3. 실행하고 첫 대화 나누기

프로젝트 폴더에서 `perch`를 실행합니다.

```sh
perch              # 새 채팅방 바로 열기
perch --resume     # 이 폴더의 이전 채팅방 목록 열기
perch --version    # 현재 버전 확인
perch update       # 최신 릴리스로 업데이트
```

1. 방이 열리면 **`/add`** 를 입력합니다.
2. **회사 → 새 세션 시작(또는 기존 세션 불러오기) → 모델 → effort** 순서로 선택합니다 (`↑`/`↓`, `Enter`, 이전 단계는 `ESC`).
   - 참여자 이름은 자동으로 `claude`, `gpt`, `gemini`로 붙습니다 (같은 회사를 또 추가하면 `claude-2`).
3. 질문을 입력하고 `Enter`를 누르면 방에 있는 **모든 AI**가 각자 답변합니다.

---

## 대화하는 법

### 누구에게 보낼지 정하기

| 입력 예시 | 동작 |
|---|---|
| `이 설계의 단점은?` | 방에 있는 **모든 AI**에게 보냅니다 |
| `@claude @gpt 이 설계의 단점은?` | 맨 앞에 태그한 **특정 AI에게만** 보냅니다 |
| `/send 3 5~7 @gemini 검증해줘` | 3번, 5~7번 메시지를 묶어서 `gemini`에게 전달합니다 |

- AI 답변은 기본적으로 **나에게만** 보이며 다른 AI에게는 가지 않습니다.
- 나중에 방에 들어온 AI는 이전 대화를 모릅니다. 필요할 때 `/send`로 원하는 메시지만 넘겨줄 수 있습니다.

### AI끼리 자동으로 대화하게 하기

AI 답변 안에 `@이름`이 들어 있으면 `[claude의 메시지]` 머리말을 붙여 태그된 AI에게 자동으로 전달됩니다.

- **`/mode auto`** *(기본값)*: 태그가 나오면 바로 전달합니다.
- **`/mode confirm`**: `claude → @gpt 전달할까요? (y/n)`을 먼저 묻고 승인할 때만 전달합니다.
- **`/limit 3`** *(기본값 3)*: 질문 하나에서 시작된 AI끼리 전달을 최대 3회로 제한합니다. `/limit off`로 제한을 풀 수 있습니다.

### 상태 줄 읽는 법

입력창 바로 아래에서 각 AI의 **상태(● 대기 / ◐ 응답 중 / ! 확인 대기) · 모델 · effort · 컨텍스트 사용량**과 전달 설정을 한눈에 볼 수 있습니다.

```text
● opus-4.6·high 12k/1M · ● gpt-5.4·medium 8k/258k · ● gemini-2.5·medium 15k/1M   [자동 · 제한 3]
```

---

## 단축키와 명령어

### 주요 단축키

| 키 | 동작 |
|---|---|
| `Enter` | 메시지 전송 / 목록에서 항목 선택 |
| `/` (맨 앞) | 명령어 자동완성 목록 열기 |
| `@` (맨 앞) | 참여자 이름 자동완성 목록 열기 |
| `↑` / `↓`, `Tab` | 후보 이동 및 선택 |
| `y` / `n` | 확인 모드(`/mode confirm`)에서 전달 승인/거절 |
| `ESC` | 팝업 닫기 / 팝업이 없으면 **진행 중인 응답과 대기열 모두 취소** |
| `Ctrl+C` / `Ctrl+D` | 종료 |

### 명령어 목록

| 명령어 | 설명 |
|---|---|
| `/add` | AI 참여자 추가 (새 세션 또는 기존 CLI 세션 이어가기) |
| `/kick <이름>` | 참여자 내보내기 |
| `/who` | 현재 참여자 목록(이름, 회사, 모델, effort) 보기 |
| `/rename <이름> <새이름>` | 참여자 이름 변경 |
| `/name <새 방 이름>` | 현재 채팅방 이름 변경 |
| `/model @이름 <모델>` | 특정 AI의 모델 변경 |
| `/effort @이름 <단계>` | effort 단계 변경 (다음 메시지부터 적용) |
| `/send <번호들> @이름... [코멘트]` | 과거 메시지 전달 (`1 2 3`, `10~20` 등 조합 가능) |
| `/mode auto\|confirm` | AI끼리 전달 방식 설정 |
| `/limit <n>\|off` | AI끼리 전달 횟수 제한 설정 |
| `/compact [@이름...]` | 대화 압축 (대상 생략 시 전원, `--summary`로 앱 방식 요약 압축 가능) |
| `/clear [@이름...]` | AI 세션을 새로 시작하고 화면 비우기 (저장된 기록은 유지) |
| `/copy <번호들>` | 메시지 원문을 클립보드로 복사 (OSC 52) |
| `/export [--tools] [파일 경로]` | 대화를 마크다운 파일로 내보내기 |
| `/style box\|plain` | 메시지 모양 변경 (테두리 상자 / 평문) |

---

## 알아두면 좋은 것

### 방 저장 위치와 폴더 기준

방과 설정은 `~/.perch/`에 저장됩니다 (`PERCH_HOME` 환경 변수로 변경 가능).

```text
~/.perch/
├── settings.json              # 앱 설정 (블록 모양 등)
└── projects/<폴더 키>/<방이름>/
    └── room.json              # 대화 기록, 참여자, 세션 ID, 전달 설정
```

- 채팅방은 **실행한 폴더별로 관리**됩니다. 방 목록(`/resume`)에는 현재 폴더에서 만든 방만 표시됩니다.
- 방은 **첫 메시지를 보낼 때** 저장됩니다. 대화 없이 설정만 하고 나가면 빈 방은 남지 않습니다.
- 방을 다시 열면 이전 대화 기록이 복원되고, 각 AI는 저장된 CLI 세션을 이어서 이전 맥락을 기억합니다.

> **주의**: 각 CLI는 실행한 폴더에서 **기본 권한 그대로** 실행됩니다. 앱은 AI의 파일 접근이나 명령 실행을 별도로 막지 않습니다.

### 알려진 문제

자세한 내용은 [`docs/KNOWN_ISSUES.md`](docs/KNOWN_ISSUES.md)를 참고하세요.

- 로그인 만료나 사용량 한도 초과가 "CLI 실패"로 표시될 수 있습니다(K2). 해당 CLI를 터미널에서 직접 실행해 상태를 확인하세요.
- `/model @gemini <모델>` 입력 중 모델 목록을 불러오는 동안에는 `Enter`가 동작하지 않습니다. `ESC`로 목록을 닫고 `Enter`를 누르세요(K3).
- `CODEX_HOME`을 사용하면 상태 줄의 Codex 컨텍스트 사용량이 비어 보입니다(K4).

---

## 개발

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo test cli::claude -- --ignored   # 실제 CLI 진단 테스트 (claude|codex|agy)
```

- 동작 세부 명세: [`docs/SPEC.md`](docs/SPEC.md)
- 코드 구조: [`docs/STATE.md`](docs/STATE.md)
- 초기 요구사항: [`docs/specs/mvp.md`](docs/specs/mvp.md)

## 라이선스

이 프로젝트는 [MIT 라이선스](LICENSE)에 **Commons Clause** 조건을 더해 배포됩니다. 사용, 수정, 배포, 개인·회사 내부 사용은 자유롭게 할 수 있습니다. 다만 Perch 자체 또는 Perch의 기능이 핵심인 제품·서비스를 **판매하거나 판매 목적으로 제공하는 것**은 허용되지 않습니다.
