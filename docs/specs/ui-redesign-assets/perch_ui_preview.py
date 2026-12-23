#!/usr/bin/env python3
"""Interactive terminal preview of the proposed perch UI redesign."""

import argparse
import os
import select
import shutil
import signal
import sys
import termios
import tty
import unicodedata

RESET = "\x1b[0m"
BOLD = "\x1b[1m"
DIM = "\x1b[2m"
UNDERLINE = "\x1b[4m"
REV = "\x1b[7m"

FG_GRAY = "\x1b[38;5;244m"
FG_BORDER = "\x1b[38;5;240m"
FG_USER = "\x1b[38;5;114m"
FG_CLAUDE = "\x1b[38;5;216m"
FG_CODEX = "\x1b[38;5;111m"
FG_WARN = "\x1b[38;5;214m"
FG_INFO = "\x1b[38;5;81m"
FG_GREEN = "\x1b[38;5;78m"
FG_WHITE = "\x1b[38;5;255m"


def char_width(ch: str) -> int:
    if unicodedata.combining(ch):
        return 0
    return 2 if unicodedata.east_asian_width(ch) in ("W", "F") else 1


def vis_width(s: str) -> int:
    """Display width ignoring ANSI CSI and OSC 8 escape sequences."""
    w = 0
    i = 0
    n = len(s)
    while i < n:
        if s[i] == "\x1b":
            if i + 1 < n and s[i + 1] == "[":
                i += 2
                while i < n and not ("@" <= s[i] <= "~"):
                    i += 1
                i += 1
                continue
            if i + 1 < n and s[i + 1] == "]":
                i += 2
                while i < n:
                    if s[i] == "\x07":
                        i += 1
                        break
                    if s[i] == "\x1b" and i + 1 < n and s[i + 1] == "\\":
                        i += 2
                        break
                    i += 1
                continue
        w += char_width(s[i])
        i += 1
    return w


def clip_plain(text: str, max_w: int) -> str:
    if max_w <= 0:
        return ""
    if vis_width(text) <= max_w:
        return text
    out = []
    w = 0
    for ch in text:
        cw = char_width(ch)
        if w + cw > max_w - 1:
            out.append("…")
            break
        out.append(ch)
        w += cw
    return "".join(out)


def wrap_plain(text: str, max_w: int) -> list[str]:
    if max_w <= 1:
        return [text]
    lines = []
    for para in text.split("\n"):
        if not para:
            lines.append("")
            continue
        cur = []
        w = 0
        for ch in para:
            cw = char_width(ch)
            if w + cw > max_w and cur:
                lines.append("".join(cur))
                cur = [ch]
                w = cw
            else:
                cur.append(ch)
                w += cw
        if cur:
            lines.append("".join(cur))
    return lines


def pad_right(s: str, width: int) -> str:
    diff = width - vis_width(s)
    return s + (" " * max(0, diff))


def osc8(label: str, url: str) -> str:
    return f"\x1b]8;;{url}\x1b\\{UNDERLINE}{label}{RESET}\x1b]8;;\x1b\\"


def box_lines(title: str, body: list[str], width: int, border_color: str) -> list[str]:
    inner_w = max(4, width - 4)
    if title:
        t_vis = vis_width(title)
        dash_count = max(1, width - 5 - t_vis)
        top = (
            f"{border_color}╭─{RESET} {title} "
            f"{border_color}{'─' * dash_count}╮{RESET}"
        )
    else:
        top = f"{border_color}╭{'─' * (width - 2)}╮{RESET}"
    rows = [top]
    for line in body:
        padded = pad_right(line, inner_w)
        rows.append(f"{border_color}│{RESET} {padded} {border_color}│{RESET}")
    rows.append(f"{border_color}╰{'─' * (width - 2)}╯{RESET}")
    return rows


def render_chat_history(width: int) -> list[str]:
    lines: list[str] = []

    user_w = max(30, int(width * 0.80))
    user_indent = " " * max(0, width - user_w)
    lines.append(f"{user_indent}{FG_USER}{BOLD}#U1 나{RESET} {FG_GRAY}→ 전원{RESET}")
    for row in wrap_plain("권한 승인 창이랑 링크 렌더링 구조 좀 봐줘", user_w):
        lines.append(f"{user_indent}{FG_WHITE}{row}{RESET}")
    lines.append("")

    ai_w = max(30, min(width - 2, int(width * 0.95)))
    lines.append(f"  {FG_CLAUDE}{BOLD}#1 claude{RESET} {FG_GRAY}· opus{RESET}")
    lines.append(f"  {DIM}▸ read_file src/ui/requests.rs{RESET}")
    lines.append(f"  {DIM}▸ read_file src/markdown/mod.rs{RESET}")

    link_req = osc8("requests.rs", "file:///path/to/perch/src/ui/requests.rs")
    link_md = osc8("markdown/mod.rs", "file:///path/to/perch/src/markdown/mod.rs")
    if width >= 96:
        lines.append(
            f"  권한 창은 {link_req}에서 single_line으로 1줄 잘림 처리되고 있고, "
            f"파일 경로 노출은 {link_md}의 end_link 때문입니다."
        )
    else:
        lines.append(f"  권한 창은 {link_req}에서 1줄 잘림 처리되고 있고,")
        lines.append(f"  파일 경로 노출은 {link_md}의 end_link 때문입니다.")
    lines.append("")

    lines.append(f"  {FG_CODEX}{BOLD}#2 codex{RESET} {FG_GRAY}· gpt-5.4{RESET}")
    for row in wrap_plain(
        "AI 출력 폭을 95%로 넓히면 코드 블록과 표가 덜 깨집니다. 하단 포커스 패널 규격을 통일하면 권한·질문·피커 전환이 깔끔합니다.",
        ai_w - 2,
    ):
        lines.append(f"  {row}")
    lines.append("")
    return lines


def render_status_bar(width: int, concise: bool) -> str:
    left = (
        f" {FG_GREEN}●{RESET} {FG_CLAUDE}claude{RESET}{FG_GRAY}(opus·high 12k/200k){RESET}"
        f" {FG_GRAY}·{RESET} "
        f"{FG_INFO}◐{RESET} {FG_CODEX}codex{RESET}{FG_GRAY}(gpt·med 8k/200k){RESET}"
    )
    mode_tag = "자동 · 간결 · 무제한" if concise else "자동 · 무제한"
    right = f"{FG_GRAY}[{mode_tag}]{RESET} "
    gap = max(1, width - vis_width(left) - vis_width(right))
    return left + (" " * gap) + right


PICKER_STEPS = [
    (
        "회사 선택",
        [
            ("Anthropic", "Claude Code 하네스"),
            ("OpenAI", "Codex 하네스"),
            ("Google", "Antigravity(agy) 하네스"),
        ],
    ),
    (
        "Anthropic › 세션 시작 방법",
        [
            ("새 세션 시작", "현재 작업 디렉터리에서 새 대화"),
            ("기존 세션 불러오기", "최근 하네스 세션 이어서 참여"),
        ],
    ),
    (
        "Anthropic › 모델 선택",
        [
            ("claude-opus-4-6", "최고 성능 · 복잡한 설계/디버깅"),
            ("claude-sonnet-4-6", "빠른 응답 · 일반 코딩/리팩터링"),
            ("claude-haiku-4-5", "초경량 · 단순 요약/검색"),
        ],
    ),
    (
        "Anthropic › claude-opus-4-6 › effort",
        [
            ("low", "빠르고 짧은 추론"),
            ("medium", "균형 잡힌 기본값"),
            ("high", "깊은 추론 · 설계/디버깅"),
        ],
    ),
]


QUESTIONS = [
    (
        "간결 모드(/concise)를 어디에 저장할까요?",
        "기존 /tools, /style은 전역 Settings, /mode는 방별 Room에 저장됩니다.",
        [
            "방별 설정 (Room에 저장)",
            "전역 설정 (Settings에 저장)",
            "둘 다 지원 (전역 기본값 + 방별 덮어쓰기)",
            "직접 입력",
        ],
    ),
    (
        "기본값은 어떻게 둘까요?",
        "새 방을 열 때 적용되는 간결 모드 기본 상태입니다.",
        [
            "꺼짐 (각 하네스 기본 답변 길이)",
            "켜짐 (짧게 압축 답변)",
            "직접 입력",
        ],
    ),
]


def render_screen(
    screen: int,
    width: int,
    height: int,
    sel: int,
    req_idx: int,
    q_idx: int,
    q_answers: dict[int, int],
    picker_step: int,
    picker_query: str,
    concise: bool,
) -> str:
    history = render_chat_history(width)
    progress: list[str] = []

    if screen == 1:
        progress = [
            f"  {FG_INFO}◐{RESET} {FG_CODEX}codex{RESET} {FG_GRAY}· Bash: cargo test --lib{RESET}"
        ]
        panel = box_lines(
            "",
            [f"{FG_GRAY}>{RESET} @claude 개편 순서 잡아줘{REV} {RESET}"],
            width,
            FG_BORDER,
        )
        footer = render_status_bar(width, concise)

    elif screen == 2:
        requests = [
            (
                "claude",
                FG_CLAUDE,
                "Bash 명령 실행을 허용할까요?",
                "cargo test --workspace -- --nocapture\n# 실패 시 백트레이스 포함 전체 출력 (긴 명령은 자동 래핑 + PgUp/PgDn 스크롤)",
                ["이번만 허용", "이 세션에서 항상 허용", "거절", "직접 입력"],
            ),
            (
                "codex",
                FG_CODEX,
                "파일 수정을 허용할까요?",
                "edit src/markdown/mod.rs (L177-L186)\n- file:// 링크 뒤 (url) 출력 제거",
                ["이번만 허용", "이 세션에서 항상 허용", "거절", "직접 입력"],
            ),
        ]
        ai_name, ai_color, question, detail, opts = requests[req_idx % len(requests)]
        other = requests[(req_idx + 1) % len(requests)][0]
        title = f"{FG_WARN}{BOLD}! 권한{RESET} {FG_GRAY}·{RESET} {ai_color}{BOLD}{ai_name}{RESET} {FG_GRAY}({(req_idx % len(requests)) + 1}/{len(requests)}){RESET}"
        body = [f"{BOLD}{question}{RESET}", ""]
        for row in wrap_plain(detail, max(10, width - 8)):
            body.append(f"  {FG_GRAY}{row}{RESET}")
        body.append("")
        cur_sel = sel % len(opts)
        for i, label in enumerate(opts):
            marker = f"{FG_WARN}▸{RESET}" if i == cur_sel else " "
            extra = ""
            if i == 3 and i == cur_sel:
                extra = f": {FG_WHITE}테스트 전에 clippy부터 돌려줘{REV} {RESET}"
            row = f"{marker} {i + 1}. {label}{extra}"
            body.append(f"{BOLD}{row}{RESET}" if i == cur_sel else row)
        panel = box_lines(title, body, width, FG_WARN)
        footer = f" {FG_GRAY}1-4 선택 · ↑↓ 이동 · Enter 확인 · Esc 거절 · Tab 다음요청 ({other} 대기중){RESET}"

    elif screen == 3:
        question, detail, opts = QUESTIONS[q_idx]
        step_dots = " ".join(
            f"{FG_INFO}●{RESET}" if i == q_idx else (f"{FG_GREEN}✓{RESET}" if i in q_answers else f"{FG_GRAY}○{RESET}")
            for i in range(len(QUESTIONS))
        )
        title = f"{FG_INFO}{BOLD}? 질문{RESET} {FG_GRAY}·{RESET} {FG_CODEX}{BOLD}codex{RESET} {FG_GRAY}({q_idx + 1}/{len(QUESTIONS)}){RESET} {step_dots}"
        body = [
            f"{BOLD}{question}{RESET}",
            f"  {FG_GRAY}{detail}{RESET}",
            "",
        ]
        cur_sel = sel % len(opts)
        for i, label in enumerate(opts):
            marker = f"{FG_INFO}▸{RESET}" if i == cur_sel else " "
            chosen = f" {FG_GREEN}(선택됨){RESET}" if q_answers.get(q_idx) == i else ""
            row = f"{marker} {i + 1}. {label}{chosen}"
            body.append(f"{BOLD}{row}{RESET}" if i == cur_sel else row)
        panel = box_lines(title, body, width, FG_INFO)
        back_hint = " · ←/Backspace 이전질문" if q_idx > 0 else ""
        footer = f" {FG_GRAY}1-{len(opts)} 선택 · ↑↓ 이동 · Enter 다음{back_hint} · Esc 취소{RESET}"

    else:
        step_title, items = PICKER_STEPS[picker_step]
        title = f"{FG_WHITE}{BOLD}AI 추가{RESET} {FG_GRAY}· {step_title}{RESET}"
        cur_sel = sel % len(items)
        body: list[str] = []
        for i, (name, desc) in enumerate(items):
            marker = f"{FG_INFO}▸{RESET}" if i == cur_sel else " "
            left = pad_right(f"{marker} {name}", 24)
            row = f"{BOLD}{left}{RESET} {FG_GRAY}{desc}{RESET}" if i == cur_sel else f"{left} {FG_GRAY}{desc}{RESET}"
            body.append(row)
        panel = box_lines(title, body, width, FG_INFO)
        back_hint = " · ←/Backspace 이전단계" if picker_step > 0 else ""
        footer = f" {FG_GRAY}↑↓ 이동 · Enter/→ 선택{back_hint} · Esc 닫기{RESET}"

    tabs = [
        (1, "1:평상시"),
        (2, "2:권한카드"),
        (3, "3:질문카드"),
        (4, "4:피커"),
    ]
    tab_str = "  ".join(
        f"{REV} {label} {RESET}" if idx == screen else f"{FG_GRAY}{label}{RESET}"
        for idx, label in tabs
    )
    banner = f"{DIM}[미리보기]{RESET} {tab_str}  {FG_GRAY}(c:간결토글 · q:종료){RESET}"

    bottom_block = progress + panel + [clip_plain(footer, width) if "\x1b" not in footer else footer]
    avail = max(1, height - len(bottom_block) - 2)
    visible_hist = history[-avail:]
    pad_lines = [""] * max(0, avail - len(visible_hist))

    frame_lines = [banner, f"{FG_BORDER}{'─' * width}{RESET}"] + visible_hist + pad_lines + bottom_block
    return "\x1b[H\x1b[2J" + "\r\n".join(frame_lines[:height])


def read_key(fd: int) -> str:
    b = os.read(fd, 1)
    if not b:
        return ""
    if b == b"\x1b":
        if select.select([fd], [], [], 0.03)[0]:
            b2 = os.read(fd, 1)
            if b2 == b"[" and select.select([fd], [], [], 0.03)[0]:
                b3 = os.read(fd, 1)
                if b3 == b"A":
                    return "UP"
                if b3 == b"B":
                    return "DOWN"
                if b3 == b"C":
                    return "RIGHT"
                if b3 == b"D":
                    return "LEFT"
                if b3 == b"Z":
                    return "SHIFT_TAB"
        return "ESC"
    return b.decode("utf-8", errors="ignore")


def main() -> None:
    parser = argparse.ArgumentParser(description="perch UI redesign terminal preview")
    parser.add_argument("--screen", type=int, default=1, choices=[1, 2, 3, 4])
    parser.add_argument("--once", action="store_true", help="Print once and exit")
    args = parser.parse_args()

    screen = args.screen
    sel = 0
    req_idx = 0
    q_idx = 0
    q_answers: dict[int, int] = {}
    picker_step = 2
    picker_query = ""
    concise = True

    if args.once or not sys.stdin.isatty():
        size = shutil.get_terminal_size((90, 28))
        print(
            render_screen(
                screen, size.columns, size.lines, sel, req_idx, q_idx, q_answers, picker_step, picker_query, concise
            )
        )
        return

    fd = sys.stdin.fileno()
    old = termios.tcgetattr(fd)
    resized = [False]

    def on_winch(_signum, _frame):
        resized[0] = True

    signal.signal(signal.SIGWINCH, on_winch)

    try:
        tty.setraw(fd)
        sys.stdout.write("\x1b[?1049h\x1b[?25l")
        sys.stdout.flush()

        while True:
            size = shutil.get_terminal_size((90, 28))
            sys.stdout.write(
                render_screen(
                    screen, size.columns, size.lines, sel, req_idx, q_idx, q_answers, picker_step, picker_query, concise
                )
            )
            sys.stdout.flush()

            while True:
                r, _, _ = select.select([fd], [], [], 0.1)
                if resized[0]:
                    resized[0] = False
                    break
                if r:
                    key = read_key(fd)
                    if key in ("q", "\x03"):
                        return
                    if key in ("1", "2", "3", "4") and screen != 4:
                        screen = int(key)
                        sel = 0
                    elif key == "UP":
                        sel = max(0, sel - 1)
                    elif key == "DOWN":
                        sel += 1
                    elif key == "\t":
                        if screen == 2:
                            req_idx += 1
                            sel = 0
                        elif screen == 3:
                            q_idx = (q_idx + 1) % len(QUESTIONS)
                            sel = q_answers.get(q_idx, 0)
                        else:
                            screen = (screen % 4) + 1
                            sel = 0
                    elif key == "SHIFT_TAB":
                        if screen == 2:
                            req_idx -= 1
                            sel = 0
                        elif screen == 3:
                            q_idx = (q_idx - 1) % len(QUESTIONS)
                            sel = q_answers.get(q_idx, 0)
                        else:
                            screen = ((screen - 2) % 4) + 1
                            sel = 0
                    elif key == "c" and screen != 4:
                        concise = not concise
                    elif screen == 3:
                        if key in ("\r", "\n", "RIGHT"):
                            q_answers[q_idx] = sel % len(QUESTIONS[q_idx][2])
                            if q_idx + 1 < len(QUESTIONS):
                                q_idx += 1
                                sel = q_answers.get(q_idx, 0)
                        elif key in ("LEFT", "\x7f", "\x08"):
                            if q_idx > 0:
                                q_idx -= 1
                                sel = q_answers.get(q_idx, 0)
                        elif key == "ESC":
                            screen = 1
                    elif screen == 4:
                        if key in ("\r", "\n", "RIGHT"):
                            if picker_step + 1 < len(PICKER_STEPS):
                                picker_step += 1
                                sel = 0
                        elif key in ("LEFT", "\x7f", "\x08"):
                            if picker_step > 0:
                                picker_step -= 1
                                sel = 0
                        elif key == "ESC":
                            if picker_step > 0:
                                picker_step -= 1
                                sel = 0
                            else:
                                screen = 1
                        elif key in ("1", "2", "3", "4"):
                            screen = int(key)
                            sel = 0
                    elif key == "ESC":
                        screen = 1
                    break
    finally:
        sys.stdout.write("\x1b[?25h\x1b[?1049l")
        sys.stdout.flush()
        termios.tcsetattr(fd, termios.TCSADRAIN, old)


if __name__ == "__main__":
    main()
