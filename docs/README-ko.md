# MailMuse

**오픈 소스 로컬 우선 데스크톱 이메일 클라이언트입니다.** Rust와 Tauri v2로 만들었으며 메일과 설정은 사용자의 기기에 저장됩니다. AI 기능은 직접 선택한 모델(API 키 사용 또는 로컬 Ollama)을 이용하며 메일 내용은 MailMuse 서버를 거치지 않습니다.

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [日本語](README-ja.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[최신 버전 다운로드](https://github.com/fxxkmkd/MailMuse/releases/latest) · Windows 10/11 · 무료 오픈 소스

## 주요 기능

- Gmail과 비슷한 화면, 대화형 스레드, 키보드 단축키, 접을 수 있는 읽기 창, 빠른 로컬 검색.
- Google 및 Microsoft 로그인, IMAP/SMTP, POP3, Exchange EWS, Windows Simple MAPI 지원.
- IMAP 및 Exchange 실시간 동기화와 새 메일 알림.
- 초안 자동 저장, 서명, 발신 별칭, 첨부 파일 알림, 전송 취소 기능.
- 선택한 AI 서비스 또는 로컬 Ollama로 요약, 할 일 추출, 답장 초안 작성, 의미 기반 검색.
- 메일 번역, 시스템 음성 읽기 및 받아쓰기.
- 로컬 연락처, 첨부 파일 센터, 메일 미리 보기, 중요도 표시, 읽음/별표 양방향 동기화.

## 설치 및 빠른 시작

[Releases](https://github.com/fxxkmkd/MailMuse/releases/latest)에서 `.exe` 설치 파일을 내려받아 실행하세요. 현재 사용자에게만 설치되므로 관리자 권한이 필요하지 않습니다. Microsoft Edge WebView2 Runtime이 필요하며, 없는 경우 설치 프로그램이 설치를 안내합니다.

1. 계정을 추가합니다. Google/Microsoft로 로그인하거나 메일 서비스를 선택한 뒤 이메일과 앱 비밀번호를 입력하세요.
2. 선택 사항: 설정 → AI 모델에서 OpenAI, Anthropic, Gemini, Ollama 또는 OpenAI 호환 서비스를 구성합니다.
3. 메일을 읽고 작성하고 번역하고 정리하세요. AI 기능은 현재 선택한 대화 스레드를 대상으로 합니다.

## 개인정보 보호

MailMuse에는 계정 시스템, 원격 측정, 클라우드 동기화가 없습니다. 메일과 인증 정보는 로컬에 저장됩니다. AI 요청은 설정한 서비스 제공자에게 직접 전송되므로 사용 전에 해당 제공자의 개인정보 처리 방침을 확인하세요.

## 문서

- [아키텍처 및 기능](architecture.md)
- [OAuth 설정](oauth.md)
- [메일 서버 자동 검색](discovery.md)
- [화면 안내](ui.md)

MIT 라이선스입니다. 자세한 내용은 [LICENSE](../LICENSE)를 확인하세요.
