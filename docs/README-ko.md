# MailMuse

**오픈 소스 로컬 우선 데스크톱 이메일 클라이언트입니다.** Rust와 Tauri v2로 만들었습니다. 메일과 계정 데이터는 기기에 저장되며 최초 설정에서 선택한 보안 수준에 따라 암호화됩니다. AI는 선택 기능입니다. 사용하도록 설정하면 필요한 내용이 MailMuse 서버를 거치지 않고 구성한 서비스로 직접 전송됩니다.

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](../LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-lightgrey.svg)](https://github.com/fxxkmkd/MailMuse/releases/latest)
[![Release](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml/badge.svg)](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/fxxkmkd/MailMuse?label=latest)](https://github.com/fxxkmkd/MailMuse/releases/latest)

**[MailMuse 다운로드](https://github.com/fxxkmkd/MailMuse/releases/latest)** · Windows 10 / 11 · MIT 라이선스

## 주요 기능

- 메일을 대화 스레드로 정리하고 로컬 검색, Gmail 스타일 검색 조건, 키보드 단축키, 조절 가능한 읽기 창을 제공합니다.
- Google / Microsoft OAuth 로그인과 IMAP/SMTP, POP3, Exchange EWS, Windows Simple MAPI를 지원합니다.
- 서버가 지원하면 IMAP IDLE 및 EWS StreamingSubscription으로 업데이트를 받습니다. 지원하지 않는 경우 폴링으로 전환하며 POP3는 폴링 방식입니다.
- 초안 자동 저장, 서명, 발신 별칭, 첨부 파일 알림, 전송 후 5초 이내 취소를 지원합니다. 첨부 파일 센터, 로컬 연락처, EML 내보내기도 제공합니다.
- 선택형 AI 요약, 작업 추출, 답장 초안, 의미 기반 검색과 번역, 시스템 음성 읽기 및 받아쓰기를 사용할 수 있습니다.
- 최초 설정에서 로컬 데이터 암호화 방식을 선택합니다. OS 자격 증명 저장소 자동 잠금 해제, 마스터 암호 방식, 또는 5분 유휴 후 자동 잠금 옵션이 있습니다.
- 간체/번체 중국어, 영어, 일본어, 한국어, 프랑스어, 독일어, 스페인어 인터페이스를 제공합니다.

## 설치 및 시작하기

[Releases](https://github.com/fxxkmkd/MailMuse/releases/latest)에서 Windows 설치 파일을 내려받아 안내에 따라 설치하세요. 현재 사용자에게만 설치되며 관리자 권한이 필요하지 않습니다. Microsoft Edge WebView2 Runtime이 필요하며, 설치되어 있지 않으면 설치 프로그램이 설치를 안내합니다.

1. 처음 실행할 때 인터페이스 언어와 로컬 데이터 암호화 수준을 선택합니다. 휴대용 및 엄격 모드에는 마스터 암호가 필요하므로 안전하게 보관하세요.
2. 서비스의 로그인 절차로 계정을 추가하거나 프로토콜을 선택하고 서버 정보를 입력합니다. 일반적으로 IMAP/SMTP를 사용하며 일부 서비스는 앱 전용 암호가 필요합니다.
3. AI와 번역은 선택 기능입니다. 설정에서 서비스, 모델 또는 로컬 Ollama를 구성하세요.

## 개인정보 및 보안

- 메일, 첨부 파일, 초안, 계정 자격 증명, 설정은 기기에서 암호화됩니다. 이는 로컬 데이터 보호이며 송수신자 간 OpenPGP / S/MIME 종단 간 암호화를 제공하지 않습니다.
- MailMuse는 휴대용/엄격 모드의 마스터 암호를 재설정할 수 없습니다. 암호나 백업이 없으면 암호화 데이터를 복구할 수 없습니다. 내보낸 메일과 첨부 파일은 암호화되지 않을 수 있습니다. [로컬 암호화 및 데이터 흐름](security.md)을 참조하세요.
- AI와 번역 기능은 명시적 동의를 받은 뒤 필요한 내용을 현재 설정된 서비스로 전송합니다. 데이터 처리와 보관 기간은 각 서비스 제공자의 정책을 따릅니다.
- 자동 요약은 기본적으로 꺼져 있고 이메일 주소 및 일부 전화번호 가림은 기본적으로 켜져 있습니다. 다만 모든 개인정보를 제거하지는 못합니다. AI 답장 초안은 사용자가 검토해야 하며 자동 전송되지 않습니다.
- Ollama 추론은 로컬 기기에서 실행됩니다. 호스팅 서비스 요청은 설정한 제공자에게 직접 전송됩니다. MailMuse에는 계정 시스템, 원격 측정, 클라우드 동기화가 없습니다.

## 메일 프로토콜과 제한

- 푸시 기능은 서버 지원 여부에 따라 달라집니다. IMAP은 IDLE을 사용하고 EWS는 StreamingSubscription을 지원하는 경우 푸시하며, 그렇지 않으면 폴링합니다. POP3는 푸시를 지원하지 않고 서버의 읽음 상태도 동기화할 수 없습니다.
- EWS는 Basic 인증을 사용하므로 호스팅 서비스가 해당 인증을 허용해야 합니다. EWS 푸시도 제공자의 구현과 정책에 좌우됩니다.
- Simple MAPI는 받은 편지함만 지원하고 이 PC에 Outlook이 설치되어 있어야 합니다. Outlook과 MailMuse는 모두 32비트 또는 모두 64비트여야 합니다.
- 첨부 파일은 메일당 최대 20 MB, 원본 메일 파일은 최대 48 MB입니다.
- 예약 전송을 사용하려면 MailMuse를 실행 상태로 유지해야 합니다. 예약 전송 실패는 자동으로 재시도되지 않습니다.

현재 Windows 10/11 설치 파일을 제공합니다. 제공자별 인증, 폴더, 푸시 지원 및 서버 정책에 따라 사용할 수 있는 기능이 달라질 수 있습니다.

## 데이터 위치

기본 데이터 폴더는 애플리케이션 옆에 생성됩니다. 해당 위치에 쓸 수 없으면 사용자 앱 데이터 폴더를 사용합니다. 실행 전에 `MAILMUSE_DATA_DIR`을 설정해 다른 위치를 지정할 수 있습니다. 백업 전에 MailMuse를 종료하고 데이터 폴더 전체를 백업하세요. 메일 캐시와 민감 정보가 포함됩니다. 앱을 제거해도 이 폴더는 자동으로 삭제되지 않습니다.

## 문서 및 개발

- [아키텍처 및 기능](architecture.md)
- [OAuth 설정](oauth.md)
- [메일 서버 자동 검색](discovery.md)
- [보안, 암호화 및 AI 데이터 흐름](security.md)
- [인터페이스 안내](ui.md)

프런트엔드는 `web/`의 ES 모듈이며 Rust/Tauri 앱은 `src-tauri/`에 있습니다. 다음 명령으로 검사할 수 있습니다.

```bash
cargo check --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
node --test web/tests/to-command.test.mjs
```

버전 태그를 push하면 GitHub Actions가 종속성 정책을 검사하고 Windows 설치 파일을 빌드합니다.

## 라이선스

MIT 라이선스입니다. 자세한 내용은 [LICENSE](../LICENSE)를 참조하세요.