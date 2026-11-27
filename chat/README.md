# CLI in Chat

MONAD CLI가 터미널에서 하는 일을 텔레그램 채팅 안에서 하는 기능입니다.
고객이 봇에서 `/agent`를 누르면, 그 뒤 보내는 메시지는 작업 지시가 됩니다.
모델이 고객마다 따로 주어진 리눅스 격리 공간(Docker 컨테이너)에서 명령을 실행하고,
파일을 만들고, 결과 파일을 채팅으로 보내 줍니다.

이 폴더의 코드는 게이트웨이(RESELLAIAPI, Rust) 안에서 돌아갑니다. 봇, 잔액, 과금이 게이트웨이에 있기 때문입니다.
실제로 연결된 전체 변경은 RESELLAIAPI 저장소 `cli-support` 브랜치의 커밋 `1179b95`이고,
같은 내용을 [`resellaiapi-agent.patch`](resellaiapi-agent.patch)로 함께 넣어 두었습니다.

```bash
# RESELLAIAPI 저장소에서
git am /path/to/chat/resellaiapi-agent.patch
```

## 파일

| 파일 | 역할 |
|---|---|
| `src/agent.rs` | 에이전트 반복: 모델 호출 → 도구 실행 → 결과 전달, 단계별 과금, 중지·한도 처리 |
| `src/sandbox.rs` | 고객별 Docker 격리 공간: 생성, 명령 실행, 파일 읽기·쓰기, 유휴 정지, 초기화 |
| `src/agent_prompt.md` | 모델에게 주는 지시문 (CLI의 작업 방식을 채팅에 맞게 고친 것) |
| `deploy/agent/Dockerfile` | 격리 공간 이미지 (Python, Node.js, git, gcc, ImageMagick, ffmpeg, pandoc 등) |
| `deploy/agent/firewall.sh` | 인터넷을 허용할 때 사설망·메타데이터·서버 자신·메일 포트 차단 |
| `resellaiapi-agent.patch` | 위 파일과 봇·설정·DB·11개 언어 문구 연결까지 포함한 게이트웨이 전체 변경 |

## CLI와 무엇이 같고 다른가

| | MONAD CLI | CLI in Chat |
|---|---|---|
| 명령이 실행되는 곳 | 사용자의 컴퓨터 | 서버의 고객별 격리 공간 |
| 도구 | shell, apply_patch, MCP, 하위 에이전트 등 | `shell`, `write_file`, `send_file` |
| 반복을 돌리는 쪽 | CLI | 게이트웨이 (격리 공간 안에는 API 키가 없음) |
| 결과 받기 | 사용자의 파일 시스템 | 채팅으로 파일 전송, `/files`, `/get` |
| 과금 | 토큰 | 토큰 + 명령 실행 시간 (`AGENT_PRICE_PER_MINUTE`) |
| 로그인·잔액 | 텔레그램 로그인, `/balance` | 봇 계정 그대로 (충전 잔액만, 체험 크레딧 불가) |

## 고객이 보는 흐름

- 작업 중에는 메시지 하나에 실행한 명령과 결과(✅ 성공, ⚠️ 실패, ⏱ 시간 초과)가 쌓이고, ⏹ 중지 버튼이 붙습니다.
- 끝나면 단계 수와 비용이 남고, 최종 답과 결과 파일이 따로 옵니다.
- 파일(20MB까지)과 사진을 보내면 작업 공간에 저장되고, 설명을 붙이면 그것이 작업 지시입니다.
- `/files` 목록, `/get <경로>` 받기, `/reset` 전체 삭제, `/new` 대화만 새로, `/chat` 일반 채팅으로.

## 격리

| 막는 것 | 방법 |
|---|---|
| 서버 장악 | 권한 전부 제거, 권한 상승 금지, 일반 사용자(uid 1000), 읽기 전용 시스템, Docker 소켓 없음 |
| 자원 독점·채굴 | CPU·메모리·프로세스 수·파일 크기 제한, 명령·작업 시간 제한, 실행 시간 과금, 동시 실행 수 제한 |
| 외부 공격·스팸 | 기본값 `AGENT_NETWORK=none`: 네트워크 장치 자체가 없음 |
| 내부망·클라우드 키 탈취 | `internet`일 때 `firewall.sh` |
| 커널 취약점 | 선택: gVisor (`AGENT_RUNTIME=runsc`) |

## 설정 (게이트웨이 `.env`)

```
AGENT=on
AGENT_NETWORK=none              # internet 으로 바꾸면 패키지 설치·웹 조회 가능
AGENT_PRICE_PER_MINUTE=0.01
AGENT_MAX_RUNNING=10
AGENT_CPUS=1
AGENT_MEMORY_MB=1024
AGENT_DISK_MB=2048
AGENT_COMMAND_TIMEOUT=120
AGENT_TASK_TIMEOUT=900
AGENT_MAX_STEPS=30
AGENT_IDLE_MINUTES=15
```

게이트웨이의 `deploy/install.sh`가 `AGENT=on`을 보면 Docker 설치, 이미지 빌드,
서비스 사용자의 docker 그룹 추가, (인터넷 허용 시) 방화벽 서비스 등록까지 합니다.

## 확인한 것과 남은 것

- 실제 Docker 격리 공간과 가짜 텔레그램·가짜 모델로 처음부터 끝까지 시험했습니다:
  파일 생성·실행·전송, 시간 초과, 중지 버튼, 단계 한도, 잔액 부족(작업 전·중), 업로드·다운로드, 초기화, 유휴 정지, 탈출 시도 차단.
- 진짜 Refuseless 모델이 도구 호출(function calling)을 지원하는지는 아직 확인하지 못했습니다.
- 에이전트와의 대화는 서버 메모리에만 있어 재시작하면 새로 시작합니다(파일은 남음).
