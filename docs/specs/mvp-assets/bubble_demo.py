#!/usr/bin/env python3
"""chatAIs 말풍선 모양 데모 (시험용, 앱 코드 아님).

사용법: python3 bubble_demo.py [a|b|c|all]
  a  테두리 상자
  b  배경색 말풍선
  c  머리줄 + 평문
마지막에 OSC 52로 #4 메시지 원문을 클립보드에 넣는다(/copy 시험).
"""
import base64, shutil, sys, unicodedata

W = shutil.get_terminal_size((100, 30)).columns
MAXW = max(30, int(W * 0.8))
RST = "\033[0m"

def fg(r, g, b): return f"\033[38;2;{r};{g};{b}m"
def bg(r, g, b): return f"\033[48;2;{r};{g};{b}m"
BOLD, DIM = "\033[1m", "\033[2m"

def cw(ch):
    return 2 if unicodedata.east_asian_width(ch) in ("W", "F") else 1
def dw(s): return sum(cw(c) for c in s)

def wrap(text, width):
    """단어(공백) 단위 줄바꿈. 한 단어가 너비보다 길면 글자 단위로 자른다."""
    out = []
    for para in text.split("\n"):
        line = ""
        for word in para.split(" "):
            cand = word if not line else line + " " + word
            if dw(cand) <= width:
                line = cand; continue
            if line: out.append(line)
            line = ""
            while dw(word) > width:
                cut, cwid = "", 0
                for ch in word:
                    if cwid + cw(ch) > width: break
                    cut += ch; cwid += cw(ch)
                out.append(cut); word = word[len(cut):]
            line = word
        out.append(line)
    return out

def pad(s, width): return s + " " * (width - dw(s))

# 참여자: 이름 -> (모델, 머리줄 색, 말풍선 배경색, 글자색)
P = {
    "나":     (None,       (230, 200, 0),  (254, 229, 0),  (20, 20, 20)),
    "gpt":    ("gpt-6",    (90, 200, 140), (28, 58, 44),   (235, 235, 235)),
    "claude": ("opus-5.5", (230, 140, 90), (62, 40, 30),   (235, 235, 235)),
    "gemini": ("gemini-4-neon", (110, 150, 240), (28, 38, 66), (235, 235, 235)),
}

MSGS = [
    (3, "나", None, "이 설계의 단점은? 짧게 세 가지만."),
    (4, "gpt", None, "단점은 세 가지입니다.\n1. 메시지마다 CLI를 새로 띄워 응답이 2~3초 느립니다.\n2. Codex 컨텍스트 값을 기록 파일에서 읽어야 합니다.\n3. Antigravity의 compact 동작이 불확실합니다."),
    (5, "claude", "gpt", "@gpt 1번은 동의하지만 MVP에서는 감수할 만합니다. 2번은 세션 기록 파일 경로가 바뀌면 깨지니 대비가 필요합니다. 예: `~/.codex/sessions/2026/12/15/rollout-*.jsonl`"),
    ("sys", None, None, "AI끼리 전달 제한 도달 (3/3)"),
    (6, "gemini", None, "제 의견은 다릅니다. 세 번째 단점은 실제 테스트로 금방 확인됩니다."),
]

def header_text(no, who, to):
    model = P[who][0]
    h = f"#{no} {who}"
    if to: h += f" → @{to}"
    if model: h += f" · {model}"
    return h

def system_line(text):
    t = f"─ {text} ─"
    return " " * max(0, (W - dw(t)) // 2) + DIM + t + RST

# ---------- A. 테두리 상자 ----------
def style_a():
    for no, who, to, text in MSGS:
        if no == "sys": print(system_line(text)); print(); continue
        col = fg(*P[who][1])
        inner = MAXW - 4
        lines = wrap(text, inner)
        boxw = min(inner, max(dw(l) for l in lines)) + 4
        boxw = max(boxw, dw(header_text(no, who, to)) + 6)
        indent = " " * (W - boxw) if who == "나" else ""
        h = f" {header_text(no, who, to)} "
        print(indent + col + "┌─" + h + "─" * (boxw - 3 - dw(h)) + "┐" + RST)
        for l in lines:
            print(indent + col + "│ " + RST + pad(l, boxw - 4) + col + " │" + RST)
        print(indent + col + "└" + "─" * (boxw - 2) + "┘" + RST)
        print()

# ---------- B. 배경색 말풍선 ----------
def style_b():
    for no, who, to, text in MSGS:
        if no == "sys": print(system_line(text)); print(); continue
        _, hc, bc, tc = P[who]
        inner = MAXW - 2
        lines = wrap(text, inner)
        bw = max(dw(l) for l in lines) + 2
        h = header_text(no, who, to)
        if who == "나":
            print(" " * (W - dw(h)) + DIM + fg(*hc) + h + RST)
            indent = " " * (W - bw)
        else:
            print(BOLD + fg(*hc) + h + RST)
            indent = ""
        for l in lines:
            print(indent + bg(*bc) + fg(*tc) + " " + pad(l, bw - 2) + " " + RST)
        print()

# ---------- C. 머리줄 + 평문 ----------
def style_c():
    for no, who, to, text in MSGS:
        if no == "sys": print(system_line(text)); print(); continue
        hc = P[who][1]
        h = f"── {header_text(no, who, to)} "
        print(BOLD + fg(*hc) + h + "─" * max(0, min(W, 60) - dw(h)) + RST)
        print(text)
        print()

def title(t):
    print(); print(BOLD + "=" * min(W, 60)); print(t); print("=" * min(W, 60) + RST); print()

if __name__ == "__main__":
    which = (sys.argv[1] if len(sys.argv) > 1 else "all").lower()
    if which in ("a", "all"): title("A. 테두리 상자"); style_a()
    if which in ("b", "all"): title("B. 배경색 말풍선"); style_b()
    if which in ("c", "all"): title("C. 머리줄 + 평문"); style_c()
    raw = MSGS[1][3]
    sys.stdout.write("\033]52;c;" + base64.b64encode(raw.encode()).decode() + "\a")
    sys.stdout.flush()
    print(DIM + "※ /copy 시험: #4 gpt 메시지 원문을 클립보드에 넣었습니다. 아무 데나 붙여넣어 확인해 보세요." + RST)
