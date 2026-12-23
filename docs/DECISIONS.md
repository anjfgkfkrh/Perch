# DECISIONS

## 앱 방식 압축은 새 세션을 지연 시작한다 (2026-12-15, mvp)
- 결정: `/compact --summary`와 자체 압축 미지원 CLI의 `/compact`는 요약을 받으면 채팅방에 보이고 세션 ID를 버린다. 새 세션은 그 AI에게 다음 메시지가 갈 때 채팅방 안내문과 요약을 앞에 붙여 시작한다.
- 이유: 압축 직후 빈 턴을 한 번 더 쓰지 않는다. 요구사항 5.10의 "첫 메시지로 해서 새 세션을 시작"을 다음 메시지에 붙이는 것으로 본다.
- 출처: mvp 단계 리뷰 질문 1, 사람 답.

## 시스템 알림은 지금은 화면에만 표시한다 (2026-12-15, mvp)
- 나중: 기록에 저장해 다시 그려도 남게 바꾼다(다음 단계 이후 고도화).
- 출처: mvp 단계 리뷰 질문 2, 사람 답("지금 당장은 유지, 나중에 저장").

## 채팅방 기본값과 표시
- 결정: 새 방의 AI끼리 전달 모드 기본값은 자동, 제한은 3이다. 이유: 요구사항 5.8 상태 줄 예시가 `[자동 · 제한 3]`. 버린 대안: 확인 모드 기본. 근거: mvp/PLAN(사람 승인), mvp/M3
- 결정: 전달되지 않은 태그도 머리줄에 방향을 보이고, 대상마다 `전달함`·`제한 도달, 전달 안 됨`·`거절함, 전달 안 됨`·`취소됨`을 시스템 알림으로 따로 보인다. 근거: mvp/PLAN(사람 승인), mvp/M9
- 결정: `@` 태그는 앞 글자를 보지 않고(`a@claude`도 태그) 뒤 경계만 ASCII 영문·숫자·`-`·`_`로 본다. 겹치는 이름은 가장 긴 것을 고른다. 근거: mvp/M3
- 결정: `/fwd`는 번호, `@이름`, 코멘트 순이고, 코멘트가 시작된 뒤의 숫자·`~`·`@` 토큰은 코멘트 글로 둔다. M3의 "코멘트 뒤 번호·`@` 토큰은 순서 오류"를 바꿈. 이유: 5.5 코멘트는 자유 문장이고 5.3은 문장 중간 `@`를 그대로 둔다. 근거: mvp/M3, mvp/fix #3(work/mvp/fix.md)
- 결정: 새 방은 이름을 묻지 않고 실행한 폴더 이름(겹치면 `-2`…)으로 만들고, `/name`으로 방 이름을 바꾼다. 근거: mvp 이후 사람 요청(2026-12-15)
- 결정: `/clear`는 세션 초기화에 더해 화면과 스크롤 기록을 지운다. `room.json` 기록은 남긴다. 버린 대안: 화면만 지우는 별도 명령. 근거: mvp 이후 사람 요청(2026-12-15)
- 결정: 입력창은 Claude Code처럼 둥근 테두리 상자로 화면 맨 아래에 두고, 상태 줄은 입력창 아래로 옮긴다(요구사항 5.8 "입력창 바로 위"를 바꿈). 근거: mvp 이후 사람 요청(2026-12-15)
- 결정: 인자 없는 `perch`는 방 목록 없이 실행 폴더 이름의 새 방을 바로 연다. 방 폴더·`room.json`·`history.json`은 첫 일반 메시지(태그 메시지 포함)를 보낼 때 만든다. `/명령`과 `//패스스루`만 쓰고 나가면 방이 남지 않는다. 방 목록은 `perch --resume`과 `/resume`으로 연다. 근거: perch 피드백 사람 답(2026-12-16), work/perch/feedback.md 2
- 결정: 화면은 대체 화면(Alternate Screen)과 앱 자체 스크롤 버퍼의 전체 화면 TUI다. 아래쪽(명령 목록·진행 영역·입력창·상태 줄)은 늘 바닥에 두고, 맨 아래면 새 줄을 따라가고 위로 올라가 있으면 위치를 지키며 `새 메시지 ↓`를 보인다. 리사이즈는 100ms 디바운스 뒤 다시 그린다. 근거: perch/PLAN(요구사항 5장 1번), perch/U1
- 결정: 마우스는 Claude Code 전체 화면 모드처럼 휠 스크롤과 앱 안 드래그 선택을 하고, 놓을 때만 OSC 52로 복사한다(끌지 않은 클릭은 복사하지 않음). `PERCH_DISABLE_MOUSE=1`이면 마우스를 받지 않는다. 근거: perch/PLAN(사람 승인), perch/U1, perch/fix #3(work/perch/fix.md)
- 결정: 사용자 메시지 번호는 `U1, U2, …`로 AI 번호와 따로 센다. 사용자 머리줄에 받은 AI(저장된 대상의 지금 이름)를 `→ 전원 (…)` 또는 `→ @a, @b`로 보인다. `/send`·`/copy`는 두 종류를 섞어 쓰고 범위 양 끝은 같은 종류여야 한다. 근거: perch/PLAN(요구사항 5장 2번), perch/U1
- 결정: `/fwd`는 `/send`로 이름을 바꾼다. 근거: perch/PLAN(요구사항 5장 4번), perch/S1
- 결정: perch 명령 표에 없는 `/명령`은 참여자가 한 명이면 그에게 넘기고, 둘 이상이면 `@이름 /명령`·`//명령`을 쓰라고 거절하고, 0명이면 `아직 없는 명령`이다. 근거: perch/U1
- 결정: 첫 화면 아이콘은 `assets/perch.svg`를 격자 그대로 하프블록으로 옮겨 그리고(`assets/make_logo.py`), 횃대 아래 노란 픽셀 `perch` 글자를 넣고 따로 글자 줄은 두지 않는다. 빈 방은 아이콘 아래 흐린 시작 안내(AI 없음 / AI 있고 대화 전)를 보이고 첫 사용자·AI 메시지가 생기면 지운다. 방 목록은 오류 표시 한 줄을 먼저 빼고 높이로 아이콘 크기를 고른다. 근거: perch/U1, perch 피드백 1·7·9(work/perch/feedback.md)
- 결정: `/resume`으로 연 방 목록에서 ESC는 원래 방(저장 전 방 포함)으로 돌아가고, `perch --resume`으로 연 목록에서만 종료다. 방 목록↔채팅은 `ui::run_room` 루프가 오간다. 근거: perch/D1, perch 피드백 8(work/perch/feedback.md)
- 결정: `plain` 블록(옛 C)도 앱이 화면 너비로 단어 단위 줄바꿈한다(요구사항 5.4 "줄바꿈은 터미널에 맡기고"와 다름). 이유: 기록은 앱 스크롤 버퍼에 렌더링한 줄이라 터미널이 줄바꿈하지 않는다(리사이즈 때 새 너비로 다시 렌더링). 원문은 `/copy`로 얻는다. 근거: mvp/M3, perch/U1
- 결정: ratatui `scrolling-regions` 기능을 끈다. 이유: 전체 화면 TUI는 `insert_before`·inline viewport를 쓰지 않아 이 기능이 필요한 곳이 없다. 넓은 글자 뒤 칸 정렬은 `src/ui/screen.rs` 회귀 테스트 `history_wide_characters_preserve_terminal_cell_alignment`가 지킨다. 근거: perch 문서 점검 후속(사람 요청, 2026-12-16)

## 저장
- 결정: 방은 실행한 폴더에 속하고 그 폴더에서만 보인다(Claude Code의 `~/.claude/projects/<폴더>`와 같은 방식). 이유: CLI의 작업 폴더·프로젝트 설정은 실행 폴더를 따르므로 다른 폴더의 방을 열면 맥락이 맞지 않는다. 폴더 키에 경로 해시를 붙여 `a-b`와 `a/b`처럼 읽는 부분이 같아도 겹치지 않게 한다. 예전 `rooms/` 방은 옮기지 않는다(어느 폴더 것인지 알 수 없다). 근거: mvp 이후 사람 요청(2026-12-15)
- 결정: CLI 작업 폴더는 방 폴더의 `workdir/`가 아니라 앱을 실행한 폴더다. 방을 다른 폴더에서 다시 열면 그 폴더에서 이어 간다(Claude `--resume`, Codex `exec resume`, Antigravity `--conversation` 모두 다른 폴더에서 같은 세션을 잇는 것을 확인함). 이유: 사용자가 연 프로젝트를 AI가 다루게 한다. 근거: mvp 이후 사람 요청(2026-12-15)
- 결정: 저장은 매번 기존 `room.json`을 읽어 파싱하고, 깨져 있으면 덮어쓰지 않는다. 엔진은 "방 저장 실패"를 알리고 메모리에서 대화를 계속한다. 이유: 깨진 기록을 보존한다. 근거: mvp/M4, mvp/M9
- 결정: 끝난 도구 줄과 Codex 중간 설명은 그 AI 답 메시지의 `tools`로 `room.json`에 저장한다. 취소·오류로 끝난 턴의 도구 줄은 그때 화면에만 남기고 저장하지 않는다. `tools`가 비면 키를 쓰지 않고, 키 없는 옛 `room.json`도 읽는다. 근거: rich-output/PLAN(사람 승인, 9장 1번), rich-output/T1
- 결정: 데이터는 `~/.perch/`(환경 변수 `PERCH_HOME`)이고 옛 `~/.chatais/` 데이터는 옮기지 않고 새로 시작한다. 근거: perch/PLAN(요구사항 5장 5번), perch/S1
- 결정: 엔진 시스템 알림 저장: 엔진은 `Event::System(String)`을 그대로 내보내고, 내보내는 순간 같은 글을 `MessageKind::System`으로 기록 끝에 넣는다(그래서 `Event::Message(n)`은 알림을 포함한 기록 위치). 알림을 넣은 차례에는 화면에 보내기 전에 방을 저장한다. `방 저장 실패: …`는 기록에 넣지 않고, 그 저장이 실패해도 실패 알림을 하나 더 내지 않는다. 화면은 다음 기록 자리가 같은 글의 시스템 알림일 때만 표시 위치를 늘린다. 근거: perch/U1
- 결정: 입력 히스토리는 방 폴더 `history.json`에 최근 200개(일반 메시지·명령, 앞뒤 공백 지움, 빈 입력·바로 앞과 같은 입력 제외)를 저장하고 `/name`을 따라간다. 히스토리 쓰기는 엔진과 같은 방 잠금을 쓴다. 근거: perch/PLAN(사람 승인), perch/U1
- 결정: 사용자 메시지의 첨부 경로는 `Message.attachments`(비면 키 없음), 붙여넣기 토큰 다음 번호는 `Room.last_input_token`(`#[serde(default)]`)으로 `room.json`에 저장한다. 근거: perch/I2
- 결정: 저장 전 방은 방 폴더 생성으로 이름을 선점하고, 첫 저장이 실패하면 선점한 폴더를 지운 뒤 메모리에서 이어간다. 저장 전 첨부 그림은 임시 폴더에 복사해 두었다가 첫 저장이 성공하면 방 폴더로 옮기고 임시 파일을 지운다(이미 패스스루로 보낸 임시 경로는 방을 닫을 때 지운다). 방을 열 때 얻은 저장 여부를 엔진과 UI가 함께 쓴다. 근거: perch/F2
- 결정: 불러온 하네스 세션은 참여자의 `guidance_pending`(`#[serde(default)]`)으로 안내문을 기다리고, 첫 채팅 답을 기록할 때 끈다(실패하면 다시 붙인다). 패스스루는 원문 그대로 보낸다. 근거: perch/D1, perch/D1 리뷰(d470f29)

## 대화 엔진
- 결정: 참여자 변경 알림과 `[이전 대화 요약]`은 일반 대화 요청에만 앞붙이고, 그 요청이 성공했을 때 붙였던 개수만큼 지운다(실패·취소면 남아 다음 요청에 다시 붙는다). M9의 "실행 직전에 꺼내 비운다"를 바꿈. 근거: mvp/M9, mvp/M10
- 결정: 확인 질문이 떠 있을 때 ESC는 그 질문 하나만 거절하고 실행 중인 AI와 큐는 그대로 둔다. 확인 질문이 없을 때 ESC는 전체 취소다. 근거: mvp/PLAN(사람 승인), mvp/M9
- 결정: 확인 모드에서는 제한에 이른 대상도 먼저 묻고, 승인할 때 센다(승인하면 그때 `제한 도달, 전달 안 됨`). 근거: mvp/M9
- 결정: 전체 취소 때 `취소됨`은 아직 실행 안 된 AI끼리 전달과 확인 대기에만 대상별로 알린다. 큐에 있던 사용자 메시지와 `/clear`·`/model`·`/effort`는 알림 없이 버린다. 늦게 도착한 실행 결과는 버린다. 근거: mvp/M9, mvp/M10
- 결정: `/clear`·`/model`·`/effort`는 그 참여자의 큐에 넣어 실행 중인 답이 끝난 뒤 적용한다. `/kick`은 바로 처리하고 그 참여자가 관련된 확인 대기도 지운다. 이유: 실행 중인 답의 세션과 기록 모델을 지킨다. 근거: mvp/M10
- 결정: `/model`로 바꾼 모델이 지금 effort를 지원하지 않으면 명령을 거절하고 가능한 단계를 알린다. 근거: mvp/PLAN(사람 승인), mvp/M10
- 결정: 5.9의 이어가기 실패 복구는 세션이 있는 참여자를 `/model`·`/effort`로 바꾼 뒤 `ResumeFailed`가 날 때 한 번만 한다. 바꾸기 전 설정은 엔진 메모리에만 두어 앱을 다시 켜면 복구하지 않고 오류로 알린다. 근거: mvp/M10
- 결정: 자체 `/compact`는 CLI가 돌려준 세션 ID를 이어 쓰고, 세션이 없는 참여자에게도 그대로 보낸다. 근거: mvp/M10
- 결정: 엔진 job은 `send`가 끝나면 이벤트 수신기를 닫고 남은 이벤트를 모두 넘긴 뒤 완료를 보낸다(송신기가 남아 있어도 멈추지 않음). 근거: rich-output/T1
- 결정: 턴이 답으로 끝나면 아직 끝나지 않은 도구는 결과 없이 닫아 저장하고, CLI 오류면 `중단됨`, ESC 취소면 `취소됨`으로 화면에만 끝낸다. 근거: rich-output/T1, src/engine.rs `finish`
- 결정: 참여자별 하네스 명령 목록은 `/kick` 때 지우고 `/clear` 때는 남긴다(다음 init에서 덮임). 근거: perch/B1 리뷰
- 결정: `/clear`는 세션 닫기를 별도 작업으로 하고 그 참여자의 다음 턴은 닫기가 끝난 뒤 시작한다. `/kick`은 실행 중 턴을 멈추고 그 작업이 끝난 뒤 세션을 닫는다. 기존 비대화형 백엔드는 `Backend::close`의 빈 기본 구현을 쓴다. 근거: perch/B1
- 결정: Google 모델 확인(`/add`·`/model`)은 그 참여자 큐 앞에 닿으면 엔진 루프 밖에서 시작하고 그동안 그 참여자를 실행 중으로 보인다. 전체 취소나 퇴장이면 확인도 멈춘다. 대기 중인 Google `/add`는 제출 순서로 확인하고 전체 취소 뒤에도 이어간다. Claude·Codex 모델 확인은 루프 안에서 한다. 근거: perch/B1, perch/B1 리뷰
- 결정: 사용자 메시지를 둘 이상의 AI가 함께 받으면 각 AI에게 가는 글의 원문 바로 앞(참여자 변경 알림·요약 뒤)에 `[수신: 이름, 이름]`을 붙이고, 안내문에 그 뜻을 적는다. 한 명이면, AI끼리 전달·`/send`·패스스루에는 붙이지 않는다. 근거: perch/PLAN(사람 승인), perch/U1
- 결정: 패스스루(`@이름 /명령`, `//명령`)는 원문만 보낸다. 참여자 변경 알림·요약·수신 머리말은 남겨 다음 일반 메시지에 붙인다. 패스스루 답의 태그는 AI끼리 전달을 시작하지 않고, 세션 이어가기 실패 때 요약 뒤 재시도를 하지 않는다. 근거: perch/U1, perch/U1 리뷰
- 결정: 안내문은 Claude 새 세션이면 `--append-system-prompt`로, Codex·Antigravity는 첫 일반 메시지 앞에 붙인다. 끄는 설정은 두지 않는다. 새 Codex·Antigravity 세션의 첫 턴이 패스스루·자체 `/compact`면 안내문 없이 보내고 `guidance_pending`으로 다음 일반 메시지에 붙인다. 근거: perch/PLAN(사람 승인), perch/U1, perch/fix #6(work/perch/fix.md)
- 결정: `/resume @이름`은 `/clear`처럼 큐에 넣어 실행 중 답 뒤에 이전 세션을 닫고 세션 ID를 바꾸며, 기존 참여자의 모델·effort를 유지한다. 새 참여자로 불러오면 세션 기록 값, 없으면 회사 기본 모델과 첫 effort다. 근거: perch/D1
- 결정: `/attach @이름`은 엔진이 그 세션 프로세스를 닫고 `Event::Attach`를 보내 `attached` 집합으로 그 참여자 큐를 멈춘다(다른 참여자의 자동 전달도 기다림). UI가 대화형 하네스를 돌린 뒤 `Cmd::Detached(id)`를 보내면 풀고 다음 작업을 시작한다. 0이 아닌 종료 상태는 실패로 보인다. 이미 연결 중이면 거절하고, 연결 중인 참여자를 `/kick`하면 세션을 다시 닫지 않는다. `Event::Attach`는 기록에 남지 않고, 거절 문구는 엔진 알림이라 남고, 복귀·실패는 화면 알림이다. 근거: perch/A1, perch/A1 리뷰
- 결정: 엔진 명령 `Cmd::UserInput`은 첨부 경로 목록을 함께 받고, 접힌 긴 글이 든 채팅은 `Cmd::UserChat { tags, text, attachments }`로 해석을 건너뛴다(대상은 펼치기 전 표시된 입력의 맨 앞 태그, 펼친 글이 `/`·`@`로 시작해도 본문, 히스토리에는 원문 앞뒤 공백 보존). 사용자 패스스루에도 첨부를 싣고, 기록에는 채팅 메시지만 첨부를 남긴다. AI끼리 전달·`/send`에는 첨부를 싣지 않는다. 근거: perch/I2, perch/I2 리뷰

- 결정: 엔진 요청 큐 `requests`는 하네스 권한·질문 요청과 확인 모드의 AI끼리 전달 확인을 도착 순서로 함께 담고(`confirmations` 큐와 `Cmd::Confirm`·`Event::Ask`는 없앰), 요청마다 1부터 붙는 ID를 둔다. 화면은 `Event::Requests(Vec<PendingView>)`를 받고 `Cmd::Answer { id, answer }`로 답하며, 엔진은 없는 ID를 버린다. 전달 확인은 `RequestAnswer::Option("forward")`면 전달, 그 밖은 거절이다. 근거: UI/PLAN(요구사항 3.1·3.2), UI/R1
- 결정: 참여자 변경 알림·설정 알림은 일반 대화 요청이 성공하면 실제로 실어 보낸 알림을 내용으로 찾아 지운다(개수로 지우지 않음). 응답 중에 알림이 바뀌면 새 알림은 남는다. 근거: UI/C1
- 결정: 간결 답변(`/concise`)은 방 기본값과 참여자별 값을 `room.json`에 저장하고(`#[serde(default)]`로 옛 방은 켬), 기본은 켬이다. `/concise on|off`는 방의 모든 AI에, `/concise @이름 on|off`는 그 AI에만 적용한다. 켜져 있으면 안내문에 간결 지시를 넣는다. 이미 세션이 있는 AI에게는 다음 일반 메시지 앞에 설정 알림 한 줄을 붙인다(참여자 변경 알림과 같은 방식, 안내문을 기다리는 세션은 안내문이 새 값을 실음). 근거: UI/PLAN(사람 승인), UI/C1
- 결정: 안내문을 보낸 턴이 끝나기 전에 간결 설정이 바뀌면, 그 턴이 성공해 세션이 열릴 때 보낸 값과 지금 값을 비교해 다르면 다음 일반 메시지에 설정 알림을 예약한다. 근거: UI/C1
- 결정: 안내문에서 "그 AI들도 같은 질문에 답하므로 그 AI에게 같은 질문을 다시 묻지 마세요." 문장을 뺀다(수신 머리말 설명만 남김). 근거: UI/PLAN(요구사항 6장 1번), UI/C1

## 답 서식
- 결정: 마크다운은 `pulldown-cmark`, 구문 색은 `syntect` + `two-face`(언어·테마가 더 넓은 쪽)이고, 정규식은 C 빌드 없는 순수 Rust(`fancy-regex`) 기능만 쓴다(`cargo tree`에 onig 없음). 근거: rich-output/PLAN(사람 승인), rich-output/M1
- 결정: 코드 블록의 긴 줄은 글자 단위로 다음 줄에 접는다(자르지 않음). 근거: rich-output/PLAN(사람 승인, 9장 3번)
- 결정: 느슨한 목록도 항목 사이 빈 줄 없이 그린다. 인용 막대 `│ `도 글자처럼 흐리게 그린다. 참조 정의는 그리지 않고 참조 링크는 ` (url)`을 붙인다. 인라인 HTML 안의 줄바꿈은 줄바꿈으로 그린다. 좁아서 글머리·인용 접두부를 다 담을 수 없으면 본문에 최소 한 칸을 주고 접두부를 줄인다. 근거: rich-output/M1
- 결정: 표 머리행은 칸 글자만 굵게, `│`·구분줄은 기본 모양이다. 자연 너비 합이 가용 너비 이하면 열 수 × 3보다 좁아도 원문으로 물러나지 않는다(최소 너비 검사는 줄여야 할 때만). 줄일 때는 가장 넓은 열(같으면 왼쪽)부터 한 칸씩 줄인다. 근거: rich-output/M2
- 결정: 화면 색은 테마(`src/theme.rs`)에서만 가져온다. 내장 `dark`(rich-output 때 색)·`light`(밝은 코드 배경, InspiredGitHub)와 `~/.perch/themes/<이름>.json`(`base` 위에 빠진 칸 채움)이고 `/theme [list|auto|<이름>]`로 고른다. 자동 감지는 시작 때 OSC 11 응답 휘도, 없으면 `COLORFGBG`, 없으면 다크다. Unix는 제어 터미널을 직접 읽고 다른 플랫폼은 `COLORFGBG`와 다크 기본값만 쓴다. 시작 때 저장된 커스텀 테마를 못 읽으면 내장 테마로 시작하고 `/theme list`에 오류를 보인다. 근거: perch/U1
- 결정: 인용 안 표가 원문으로 떨어지면 원문 줄의 앞 `> `를 빼고 인용 막대만 붙인다(K9). 근거: perch/U1

- 결정: AI 답 블록 너비는 `min(화면 너비 × 95%, 화면 너비 - 2)`(`AI_BLOCK_WIDTH_RATIO`), 사용자 블록은 80%(`BLOCK_WIDTH_RATIO`)로 나눈다. 근거: UI/PLAN(사람 승인, 미리보기), UI/C1
- 결정: `file://` 링크는 ` (url)` 없이 라벨만 밑줄로 그리고 기록 영역에서 OSC 8 하이퍼링크를 건다. ratatui가 선택 영역 변경 등으로 라벨의 한 글자만 다시 그릴 수 있어 표시 글자마다 OSC 8 열기·닫기를 넣고, 주소에 제어 문자가 있으면 OSC 8을 싣지 않는다. 좁은 표가 원문 배치로 돌아갈 때도 파일 링크 자리를 라벨로 보인다. 표 안 링크의 OSC 8은 하지 않았다(K15). 근거: UI/PLAN(요구사항 5.2), UI/C1
- 결정: 테마에 카드 색 `warning`·`info`·`success`를 더한다(커스텀 파일은 `base`에서 채움). 근거: UI/U1

## 도구 사용 표시
- 결정: 테스트를 위해 `Chat::key`를 `key_action`(화면 없이 `KeyAction::{Engine, Submit}`)과 제출로 나눈다. 근거: rich-output/T2
- 결정: 블록 모양은 `box`(옛 A 테두리 상자)와 `plain`(머리줄 + 2칸 들여쓴 본문, 기본) 둘이다. 옛 B 말풍선은 없앤다. `settings.json`의 옛 `a`는 `box`, `b`·`c`·모르는 값은 `plain`으로 읽고 저장은 새 이름이다. 3칸 미만의 `box`는 `plain`으로 그린다. 근거: newstyle/PLAN(요구사항 2장), newstyle/U1
- 결정: 사용자 블록은 두 모양 모두 가장 긴 본문 줄과 머리줄 중 넓은 쪽을 폭으로 삼아 오른쪽 끝에 붙이고, 머리줄은 블록 안 오른쪽 정렬이다. 근거: newstyle/PLAN(요구사항 2.2장), newstyle/U1
- 결정: 도구 줄·중간 설명·사고·상태는 두 모양 모두 AI 블록 안, 본문 위에 그린다. 근거: newstyle/PLAN(사람 승인)
- 결정: 일반 대화 턴마다 기록 꼬리에 AI별 진행 중 블록을 시작 순서로 두고 그 AI 이벤트만 다시 그린다. 답이 저장되면 고정 기록으로 옮긴다. 근거: newstyle/PLAN(요구사항 3장), newstyle/U1
- 결정: 실행 중 도구 줄은 회전 표시 없이 고정 표시 `▸ 라벨  ⋯`로 구분한다(화면을 주기적으로 다시 그리는 타이머를 두지 않음). 끝나면 같은 줄에 `⎿ 요약`이 붙는다. 근거: newstyle/PLAN(사람 승인)
- 결정: 하단 진행 영역은 `복사함 (N자)` 알림에만 쓴다. `답하는 중… (ESC 취소)`는 진행 중 블록의 맨 아래 흐린 줄로 옮긴다. 근거: newstyle/PLAN(사람 승인)
- 결정: 오류·ESC 취소로 턴이 끝나면 이미 보이던 답 글 조각은 지우고(저장되지 않아 다시 그리면 사라지므로) 도구 줄만 화면 기록에 남긴다. 근거: newstyle/PLAN(사람 승인, 비평 7번 답)
- 결정: Claude가 도구 호출 앞에 쓴 글을 중간 설명으로 저장한다(전에는 버림). 요구사항 4장의 "중간 설명 줄로 바뀐다"를 세 하네스에 똑같이 적용한 것이다. 근거: newstyle/PLAN(사람 승인)
- 결정: 답 글 조각은 `CliEvent::TextDelta`로 받는다. Claude는 `--include-partial-messages`의 `text_delta`만, Codex는 `item/agentMessage/delta`(다른 `itemId` 사이에 `\n\n`), Antigravity는 `agent_message_chunk`다. 조각은 저장하지 않는다. 근거: newstyle/PLAN(요구사항 4장), newstyle/F0, newstyle/U1
- 결정: `/kick`으로 실행 중 턴을 끝낼 때도 진행 중 도구를 `취소됨`으로 닫고 `TurnEnd`를 보낸다. 나간 참여자 블록의 이름·모델은 방의 나간 참여자 목록에서 찾는다. 근거: newstyle/U1
- 결정: 1~2칸 터미널에서는 본문이 가려지지 않게 `plain` AI 들여쓰기를 줄여 본문에 한 칸을 남긴다. 근거: newstyle/U1

## CLI 연동
- 결정: 도구 시작·끝 짝 맞추기는 `src/cli/mod.rs`의 공용 `ToolEvents`(id → 끝남 여부)가 Codex·Antigravity에 똑같이 한다. 끝만 오면 시작을 먼저 내고 중복 시작·끝은 버린다. 종료 코드 요약은 `label.rs` `exit_code_summary`를 같이 쓴다. 근거: rich-output/C2
- 결정: 도구 라벨 인자는 60칸에서 말줄임한다. 여러 줄 셸 명령은 첫 줄 + ` …`. 근거: rich-output/C1
- 결정: 요구사항 6.1의 "개인 설정 차단"과 "앱 전용 작업 폴더"를 하지 않는다. 세 CLI 모두 실행한 폴더에서 개인 설정·프로젝트 설정·MCP·도구를 평소대로 쓴다. 이유: 사람이 평소 쓰는 하네스 그대로 프로젝트를 다루게 한다. 제한할 이유는 토큰뿐이다(Claude 새 세션 기본 맥락 737 → 29,698토큰). 버린 대안: 프로젝트 설정만 켜기(`--setting-sources project,local --strict-mcp-config`). 안내문은 mvp 때 `--system-prompt`로도 도구와 CLAUDE.md가 동작함을 확인했고, 지금은 하네스 기본 지침을 살리려 `--append-system-prompt`로 넘긴다(perch). 근거: mvp 이후 사람 요청(2026-12-15)
- 결정: Claude 현재 컨텍스트는 `usage.iterations`의 마지막 호출 값이다. 이유: 도구를 쓴 턴의 `usage`는 호출 합이라 3번 호출 턴에서 실제 17.6k가 52.5k로 보였다. 근거: `tests/fixtures/claude/tool_turns.json`
- 결정: Codex 실행에 개인 설정 끄는 옵션(`--ignore-user-config`·`--ignore-rules`·`--disable`)을 넣지 않는다. 이유: 개인 설정을 켜 두기로 했다(위 6.1 결정). 근거: mvp/M7, mvp 이후 사람 요청(2026-12-15)
- 결정: Codex effort는 CLI가 지원하는 단계를 모두 보인다(`ultra`·`persistent` 포함, 모델마다 다름). 근거: mvp/PLAN(사람 승인), mvp/M1
- 결정: Google 모델 목록(지금은 ACP `session/new` 응답의 `models.availableModels`, mvp 때는 `agy models`) 조회 실패는 캐시하지 않는다(성공만 `CliBackend`가 기억). 후보 목록·선택기는 ESC나 `/add` 때 다시 불러온다. M8·M12의 "실패도 세션 동안 기억"을 바꿈. 이유: 한 번 실패하면 앱을 다시 켤 때까지 Google 모델을 고르지 못했다. 근거: mvp/M8, mvp/M12, mvp/fix #6(work/mvp/fix.md)
- 결정: 기존 세션 목록은 각 하네스 자체 `/resume`이 보이는 범위와 이름을 따른다. Claude는 현재 작업 폴더(Claude 세션은 폴더별 저장소라 다른 폴더에서 이어갈 수 없음), Codex·Antigravity는 모든 폴더다. 이름은 Claude가 사용자 제목 → AI 제목 → 첫 입력, Codex가 스레드 이름 → 첫 메시지, Antigravity가 `session/list`의 `title`이다. 이유: 사람이 하네스 `/resume`에서 보던 agentflow 세션이 perch에서 안 보여 혼란스러웠다. 근거: perch 피드백 사람 답(2026-12-16), work/perch/feedback.md 3·4
- 결정: 다른 폴더에서 만든 하네스 세션을 불러오면 그 세션이 만들어진 폴더에서 일한다. 세션의 `cwd`가 perch 실행 폴더와 다르면 `Participant.session_dir`(`#[serde(default)]`)에 저장해 요청 작업 폴더(하네스 프로세스, Codex `thread/resume`·Antigravity `session/load`의 `cwd`)와 `/attach` 실행 폴더로 쓴다. `/clear`는 지우고 다른 세션 불러오기는 바꾸며 앱 방식 압축은 유지한다. 첨부 상대 경로는 perch 실행 폴더 기준이다. 폴더가 없으면 perch 폴더로 대신하지 않고 `/clear`를 권하는 오류로 알린다. 이유: 세션의 파일 맥락이 그 폴더에 있다. 버린 대안: perch 실행 폴더에서 이어가기. 확인: Codex `thread/resume` 응답의 `cwd`가 넘긴 폴더임을 실제로 봄, Antigravity 실제 동작은 확인 안 함. 근거: perch 이후 사람 결정(2026-12-16, "세션 기존 폴더에서 일하는걸로"), fix/session-workdir 3afb06b
- 결정: `//plugin`처럼 하네스의 대화형 화면 전용 명령도 패스스루로 그대로 보내고 하네스 답("isn't available in this environment" 등)을 보인다. 미리 막거나 `/attach`로 자동 전환하지 않는다. 근거: perch 피드백 사람 답(2026-12-16), work/perch/feedback.md 6
- 결정: 세 하네스를 턴마다 비대화형으로 띄우지 않고 양방향 프로토콜의 장기 세션 프로세스로 쓴다(Claude `-p --input-format stream-json --output-format stream-json`, Codex `app-server`, Antigravity `acp`). 참여자 세션마다 프로세스를 살려 두고, 오류로 끝난 턴이나 스스로 끝난 프로세스는 버리고 다음 턴에 같은 세션 ID로 다시 띄운다. 공통 프로세스 관리부는 `src/cli/mod.rs`로 빼지 않고 어댑터마다 같은 모양(`Sessions`·`serve`)으로 둔다. 근거: perch/PLAN(요구사항 5장 6번), perch/B1, perch/B2, perch/B3, perch/B4
- 결정: 하네스 시간 초과는 마지막 줄 이후 300초이고 사람 응답을 기다리는 동안은 멈춘다. 근거: perch/B3 리뷰, src/cli/claude.rs·codex.rs `serve`
- 결정: Claude는 모델·effort·권한 모드·작업 폴더가 바뀌면 `--resume`으로 다시 연다. 권한 모드가 없으면 실행 인자에서 빼 하네스 설정을 읽고, 프로토콜의 `default`는 실행 플래그 `manual`로 넘긴다. 명령 이름은 `init.slash_commands`, 설명은 `commands_changed`에서 받고 `initialize`는 보내지 않는다. 사고는 `--thinking-display summarized`로 받고 빈 사고 블록은 버린다. `system/status` 문자열은 `Status`다. 근거: perch/B2
- 결정: Claude 새 세션 프로세스는 `system/init` 또는 `result`의 `session_id`를 처음 볼 때 표에 등록하고, 그 전에 호출자가 떠나면 프로세스도 끝난다. 중단된 턴은 중단 제어 요청 뒤 그 턴의 남은 줄을 `result`까지 읽어 버리고, 턴 사이 줄도 읽어 버린다. 근거: perch/B2 리뷰
- 결정: Claude `is_error:true` 결과는 `result` 글을 오류로 보인다(K2). `Read` 결과 요약은 Read 도구 id를 기억해 끝의 빈 번호 줄(`N\t`) 하나만 빼고 센다(K11). 근거: perch/B2, perch/B2 리뷰
- 결정: Codex `read-only` 권한 모드는 `untrusted` + `approvalsReviewer: user`, `plan`은 질문을 낸 협업 모드다. 권한 모드가 바뀌면 같은 스레드를 새 프로세스에서 연다. `turn/start`에 `summary`를 보내지 않는다(`detailed`도 추론 글이 비어 왔다). 턴 사이 서버 요청에는 답하지 않고 `skills/changed`만 보며, 턴 안의 모르는 요청은 `-32601`, 중단 뒤 온 승인 요청은 `cancel`로 답한다. 근거: perch/B3, perch/B3 리뷰
- 결정: Codex 컨텍스트는 `thread/tokenUsage/updated`의 `last.inputTokens`와 `modelContextWindow`이고, 창 값이 없을 때만 `config.rs` 모델 표 값이다(관찰 못 한 `gpt-6.2-astra`는 272,000). 근거: perch/B3
- 결정: `/compact`는 세 하네스 모두 자체 압축이다. Codex는 `thread/compact/start`, Claude·Antigravity는 `/compact`를 프롬프트로 보낸다. 빈 답이 정상이다. 앱 방식은 `/compact --summary`뿐이다. 근거: perch/B3, perch/B4 리뷰, perch/V1 리뷰
- 결정: Antigravity는 세션마다 살려 둔 `agy acp`로 연동하고 작업 폴더가 바뀌면 새로 띄워 `session/load`로 잇는다. 설정 변경은 `session/set_config_option`, `-32601`이면 `session/set_model`·`session/set_mode`, 둘 다 없으면 `session/load`로 다시 읽어 확인한다. 답은 새 도구 호출이나 다른 `messageId`가 경계이고, 경계 앞 조각은 중간 설명, 마지막 경계 뒤 조각이 최종 답이다. `update_steps`·`plan`은 `Status` 한 줄이다. 권한 요청에 거절 선택지가 없으면 `cancelled`로 답하고, 처리하지 않는 서버 요청은 `-32601`이다. 근거: perch/B4, perch/B4 리뷰
- 결정: Antigravity 컨텍스트는 `usage_update`의 `used`/`size`이고(`context_delta` 누적 계산은 지움), 표 값은 그것이 없을 때의 대체값이다. 모델 목록은 `agy models` 대신 ACP `session/new` 응답의 `models.availableModels`(effort 접미사 제거·중복 제거)다. 근거: perch/B4 리뷰
- 결정: 첨부는 `CliRequest::attachment_inputs` 한 곳에서 바꾼다. 그림 확장자는 대소문자를 가리지 않고 경로는 작업 폴더 기준 절대 경로다. Claude는 이미지 블록, Codex는 `localImage`(파일 존재 확인 안 함), Antigravity는 이미지 능력이 있으면 이미지 블록이다. 그림이 아닌 파일과 이미지로 못 보낸 그림(Claude·Antigravity 읽기 실패 포함)은 `[첨부: <절대 경로>]` 줄로 붙인다. 근거: perch/I2, perch/I2 리뷰
- 결정: 하네스 fixture는 실제 프로토콜 기록을 가린 `tests/fixtures/*/proto_*`(이메일·조직·계정 id·홈 경로·설정 본문 가림, 남의 대화는 자리표시)와 필드를 골라 뽑은 `store_*`다. 재생 테스트는 진단용 요청을 빼거나 구현이 고른 요청 모양으로 맞춘다. 근거: perch/F0, perch/B4
- 결정: 실제 하네스 테스트는 `--test-threads=1 --nocapture`로 직렬 실행하고, Claude 모델은 `claude-haiku-5-5`로 적는다. 프로세스 수·유지는 `/proc`에서 테스트 작업 폴더를 cwd로 갖는 자식 pid로 확인한다(Linux 전용). 그림 전달 테스트는 색 답에 더해 도구 이벤트가 없음도 본다. 세션 목록 실제 테스트는 호출 셸의 `PWD`를 기준으로 한다. 근거: perch/V1, perch/V1 리뷰, perch/V2, perch/F1
- 결정: Claude 도구 결과 배열의 글은 줄바꿈으로 이어 줄 수를 센다. `Bash`에 `command`가 없으면 라벨은 `Bash`, 작업 폴더 밖 파일 경로는 절대 경로 그대로다. `id`·`name`(`tool_use_id`)이 문자열이 아닌 블록은 이벤트 없이 버린다. 오류는 종료 코드가 아니라 턴의 `result` 줄로 가른다: `is_error:true`면 `result` 글(비면 stderr 첫 줄), `result` 전에 프로세스가 끝나면 stderr로 가르고, stderr의 `No conversation found with session ID:`는 이어가기 실패, `[claude-code:unrecognized_model]`이나 404 모델 오류는 잘못된 모델이다. 근거: rich-output/C1, perch/B2, src/cli/claude.rs `command_error`
- 결정: Codex 답은 `item/completed`의 `agentMessage` 중 `phase:"final_answer"`인 것만 `\n\n`으로 잇고, 그 밖 `agentMessage`(phase 없음 포함)는 중간 설명이다. `phase` 없는 옛 형식을 모두 잇는 규칙은 없다. 도구는 `item/started`·`item/completed`의 `commandExecution`(`$ 명령`, `bash`·`sh`·`zsh`(경로 허용) `-lc`·`-c` 한 겹과 바깥 따옴표는 벗김, 명령이 없으면 `Command`), `fileChange`(`Edit(첫 경로)`), `webSearch`(`WebSearch(검색어)`), `mcpToolCall`(도구 이름, 없으면 `MCP`)이다. 결과는 `exitCode`가 있으면 종료 코드·줄 수(`aggregatedOutput`), 없으면 `status` `failed`→`오류`, `declined`→`거절`, 그 밖 `완료`. 근거: rich-output/C2, perch/B3, src/cli/codex.rs `item`·`item_label`·`item_result`

- 결정: 하네스 요청 모델은 `HarnessRequest { questions: Vec<Question>, deny_text }`이고(`allow_text`를 바꿈), `Question`은 질문 글·`header`·선택지(`RequestOption.description`)·`multi_select`·`allow_text`다. 답은 `RequestAnswer::{Option, Reject, RejectWith(사유), Answers(Vec<QuestionAnswer>)}`, `QuestionAnswer::{Chosen(ids), Text}`이다. 요청 보내기는 `cli::prompt` 한 곳이고 질문이 있으면 `Question`, 없으면 `Permission`이다. 근거: UI/PLAN(요구사항 3.3·3.4), UI/R1
- 결정: 거절 사유는 Claude만 받는다(`deny`의 `message`, `deny_text: true`). Codex·Antigravity는 실을 필드가 없어 `deny_text: false`이고, Antigravity는 `RejectWith`를 거절로 본다. Claude 복수 선택 답은 라벨을 `", "`로 이은 문자열이다. Codex `agentMessage.questions`에는 설명·복수 선택이 없고, 실험적 `item/tool/requestUserInput`은 실제 이벤트를 보지 못해 다루지 않는다. 근거: UI/F0, UI/R1
- 결정: Claude 단일 선택 질문에 여러 선택지 ID가 온 `Chosen`은 거절(`deny`)한다. Codex 묶음 답 수가 질문 수와 다르면(거절 포함) 모든 질문의 답을 `응답 건너뜀`으로 보낸다. 근거: UI/R1
- 결정: 권한 요청 `detail`에 실행 내용을 넣는다: Claude는 `description` + `$ <command>`(Bash) 또는 `file_path`(파일 도구) 또는 `input` JSON, Antigravity는 `toolCall.title` + `rawInput.toolSummary`(같으면 하나). 근거: UI/PLAN(요구사항 3.3), UI/R1
- 결정: 프로토콜 기록용으로 하네스를 띄울 때 `CLAUDE*`·`ANTHROPIC*` 환경 변수를 빼고, fixture `init` 줄의 MCP 서버·`mcp__*` 도구·slash_commands·agents·skills·plugins와 `commands_changed.commands`는 비운다. 근거: UI/F0
- 결정: 실제 Claude 거절 사유 테스트(`real_claude_deny_reason`)는 첫 권한 요청만 `RejectWith`로 답하고 이후 요청은 허용하며, 사유가 최종 답·`ToolStarted` 라벨·`ToolFinished` 결과 중 하나에 드러나면 통과로 본다. 실제 테스트 이름 여러 개는 `--` 뒤에 둔다. 근거: UI/V1

## 화면 입력
- 결정: 생략 가능한 태그 자리는 `@`를 친 뒤에만 이름 후보를 띄우고, 필수 인자 자리는 빈 접두어에서도 띄운다. 근거: mvp/M12
- 결정: 시작 때 방 고르기는 `src/ui/rooms.rs`, `/add` 선택기는 `src/ui/picker.rs`다. M11이 방 고르기를 `picker.rs`에 두었던 것을 이름이 겹쳐 옮김. 근거: mvp/M11, mvp/M12
- 결정: UI가 직접 띄우는 알림(`/theme`, `/tools`, `/attach` 복귀 등)은 화면에만 그리는 일시 알림이다. `room.json`에 저장하지 않아 다시 그리기·방 다시 열기 뒤에는 보이지 않는다. 엔진 알림만 저장한다. 이유: 화면 설정 변경은 대화 기록이 아니다. 근거: perch 단계 리뷰 사람 답(2026-12-16)
- 결정: ESC는 후보 목록 닫기(실패한 모델 목록 다시 부르기) → 입력 비우기 → 확인 거절 → 요청 거절 → 전체 취소 순이다. 근거: perch/U1, perch/fix #2(work/perch/fix.md)
- 결정: `@태그`를 붙여 보낸 일반 메시지 뒤에는 입력창을 그 태그로 미리 채운다. 태그 없이 보냈거나 명령이면 비운다. 히스토리 탐색을 끝내면 초안 내용과 커서를 함께 돌려준다. 근거: perch/PLAN(요구사항 5장 3번), perch/U1
- 결정: 붙여넣은 그림의 주 경로는 붙여넣은 파일 경로(그림은 방 첨부 폴더로 복사)이고, `Ctrl+V`는 kitty OSC 5522 → `wl-paste`·`xclip` → 안내 순이다. 새 crate는 없다. 경로가 아닌 글이 3줄 이상이거나 800자 이상이면 `[붙여넣은 글 #N +M줄]`로 접고 보낼 때 펼친다. 근거: perch/PLAN(사람 승인), perch/I2
- 결정: `src/ui/mod.rs`는 `run`·`run_room`·이벤트 루프만 두고 `keys`·`chat`·`requests`·`harness_menu`·`history`·`terminal_theme` 등으로 나눴다. `render`↔`markdown` 순환과 `store`→`render` 의존은 `src/text.rs`·`src/settings.rs`로 끊었다. 근거: perch/PLAN(사람 질문에 대한 판단), perch/U1, perch/U1 리뷰

## 하단 포커스 박스와 요청 카드
- 결정: 하단은 포커스 박스 하나(입력창·요청 카드·피커 가운데 키보드 포커스가 있는 것)와 맨 아래 한 줄(입력창이면 상태바, 카드·피커면 키 힌트 줄)이다. 박스 높이는 화면 높이 절반(최소 6줄)까지다. `/resume` 방 목록도 같은 하단 박스 규격이다. 화면 모양 기준은 사람이 준 미리보기 `docs/specs/ui-redesign-assets/perch_ui_preview.py`(카드 머리·`▸` 표시·힌트 문구·피커 설명 칸)이고 상태바만 아래 결정을 따른다. 근거: UI/PLAN(사람 승인), UI/U1
- 결정: 입력창에 손댄 글이 있거나 피커가 열려 있을 때 요청이 오면 카드로 덮지 않고 배지 `! <이름> 요청 대기 (Tab으로 이동)`만 보이고, Tab으로 카드를 연다. 손대지 않은 `@태그` 프리필만 있으면 글이 없는 것으로 본다. 근거: UI/PLAN(사람 승인), UI/U1
- 결정: `Tab`/`Shift+Tab`은 아직 답하지 않은 요청 사이와(입력 글이나 피커가 있으면) 그 자리까지 돈다. 후보 목록이 보이는 입력창에서는 `Tab`이 후보 고르기이고 `Shift+Tab`은 늘 요청으로 간다(ESC로 닫은 후보는 Tab을 막지 않음). 근거: UI/U1, UI/fix #5(work/UI/fix.md)
- 결정: 상태바는 참여자마다 `● opus-5.5·high 12k/1M`이고 점 모양이 상태(`●` 대기, `◐` 작업중, `!` 권한대기), 점 색이 참여자 색, 이름은 없다. 방 설정 칸은 `[자동 · 간결 · 무제한]`이고 간결이 꺼지면 `간결`을 빼고(일부만 켜졌으면 `간결 일부`), 제한 없음은 `무제한`, 숫자는 `제한 3`이다. 근거: UI/PLAN(사람 승인), UI/C1, UI/U1
- 결정: 카드 높이가 모자라면 선택지는 고른 줄이 든 구간만 보이고, 선택지만으로 카드가 차면 본문에 남은 높이의 절반까지 자리를 남겨 `PgUp`/`PgDn`으로 스크롤할 수 있게 한다. 근거: UI/U1, UI/fix #1(work/UI/fix.md)
- 결정: 카드의 한 줄 직접 입력에 붙여넣으면 줄바꿈·제어 문자를 지운다. 직접 입력으로 답한 질문 단계로 돌아와 다시 직접 입력을 고르면 전 답을 채운 채 열어 그대로 넘기거나 고칠 수 있다. 근거: UI/U1, UI/fix #2(work/UI/fix.md)
- 결정: 답을 보낸 요청은 엔진의 큐 갱신 전까지 화면에 남아도 다시 답하지 않고, 상태 점·배지·Tab 순환에서 뺀다. 근거: UI/U1
- 결정: 피커 힌트와 요청 대기 배지가 한 줄에 안 들어가면 힌트를 먼저 줄인다. 근거: UI/U1
- 결정: 질문 카드는 그 질문의 `header`(없으면 요청 `detail`)가 비지 않으면 질문 글 아래 2칸 들여 흐리게 보인다. 근거: UI/U1 리뷰, src/ui/requests.rs `Card::new`
- 결정: 피커는 머리에 진입과 단계 경로(`AI 추가 · Anthropic › 모델 선택`), 항목 오른쪽에 설명 칸을 보이고 검색 필터는 없다. `←`/`Backspace`/ESC는 이전 단계, 첫 단계의 ESC는 닫기다. 다른 폴더 세션의 폴더 이름도 설명 칸에 둔다. 근거: UI/PLAN(요구사항 4장), UI/U1

## 대화 내보내기
- 결정: `/export`의 "메시지가 없으면"은 사용자·AI 메시지가 하나도 없을 때이고, 알리는 메시지 수도 이 둘만 센다. 시스템 알림은 파일에 인용문으로 넣는다. 근거: export/FLOW.md(사람 결정), export/PLAN.md
- 결정: `--tools`는 도구 줄과 중간 설명만 넣고 상태 줄과 사고 줄은 뺀다. 근거: export/FLOW.md(사람 결정), export/PLAN.md
- 결정: 파일에서 보낸 이는 `나`가 아니라 `사용자`다(방 밖에서 읽는 파일이고 `/send`·`/copy` 묶음과 같음). 받는 이 표기는 화면과 같은 함수를 쓴다. 나간 참여자는 이름이 다시 쓰일 수 있어 ID로 찾고 `(나감)`을 붙인다. 근거: export/PLAN.md(사람 승인), export/T01/brief.md
- 결정: `/clear`로 화면에서 지운 메시지도 내보낸다. 이유: `/clear`는 화면과 세션만 비우고 방 기록은 남긴다. 근거: export/PLAN.md(사람 승인)
- 결정: 첨부·도구 줄·중간 설명은 본문 앞에 둔다(본문의 닫히지 않은 코드 울타리에 묻히지 않게). 도구 줄은 목록이 아니라 인용문이다(본문이 목록으로 시작하면 합쳐짐). 본문은 다듬거나 이스케이프하지 않는다. 근거: export/T01/brief.md
- 결정: 띄어쓰기가 든 경로를 받고, `--tools`는 맨 앞에서만 받는다. 다른 `--` 말과 `/`로 끝나는 경로는 사용법으로 거절한다(`a.md --tools.md`나 숨김 파일 `폴더/.md`가 생기지 않게). `~`와 따옴표는 풀지 않는다. 근거: export/PLAN.md(사람 승인), export/T01/brief.md
- 결정: 첨부가 딸린 `/export`는 거절한다. 붙여넣은 기존 파일 경로가 `[file #1]` 토큰이 되기 때문이고, 토큰을 경로로 되돌리는 안은 뜻이 불분명해 버렸다. 근거: export/PLAN.md(사람 승인), export/T01/brief.md
- 결정: 파일은 늘 `create_new`로 열고, 기본 이름은 이미 있을 때만 다음 번호로 간다. 만든 뒤 쓰기가 실패하면 그 파일만 지우고, 지우기도 실패하면 처음 쓰기 오류를 알린다. 방 잠금은 파일을 쓰기 전에 놓는다. 근거: export/T01/brief.md, export/02-build.md
- 결정: 하네스 자체의 `/export`는 다른 perch 명령과 같이 `@이름 /export`나 `//export`로 부른다. 근거: export/PLAN.md(사람 승인)
- 결정: 참여자가 0명이면 파일에 `참여자:` 제목은 두고 목록만 뺀다. 근거: export/02-build.md
