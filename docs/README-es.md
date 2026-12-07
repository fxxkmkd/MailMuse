# MailMuse

**Cliente de correo de escritorio de código abierto y con prioridad local.** MailMuse está creado con Rust y Tauri v2. Los correos y datos de las cuentas permanecen en tu dispositivo y se cifran según el nivel de seguridad que elijas durante la configuración inicial. La IA es opcional; cuando se activa, el contenido necesario se envía directamente al servicio que configures, sin pasar por un servidor de MailMuse.

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](../LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-lightgrey.svg)](https://github.com/fxxkmkd/MailMuse/releases/latest)
[![Release](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml/badge.svg)](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/fxxkmkd/MailMuse?label=latest)](https://github.com/fxxkmkd/MailMuse/releases/latest)

**[Descargar MailMuse](https://github.com/fxxkmkd/MailMuse/releases/latest)** · Windows 10 / 11 · Licencia MIT

## Funciones

- Organiza mensajes en conversaciones y ofrece búsqueda local con filtros tipo Gmail, atajos de teclado y un panel de lectura ajustable.
- Inicio de sesión con OAuth de Google / Microsoft y compatibilidad con IMAP/SMTP, POP3, Exchange EWS y Windows Simple MAPI.
- IMAP IDLE y EWS StreamingSubscription reciben cambios cuando el servidor lo permite; si no, se utiliza la consulta periódica. POP3 siempre se consulta periódicamente.
- Redacción con guardado automático de borradores, firmas, alias de remitente, aviso de adjuntos y cinco segundos para deshacer el envío. Incluye centro de adjuntos, contactos locales y exportación EML.
- Resúmenes de IA, extracción de tareas, borradores de respuesta y búsqueda semántica opcionales; también traducción, lectura en voz alta y dictado del sistema.
- En la primera configuración puedes elegir el cifrado de datos locales: desbloqueo automático con el almacén del sistema, modo portátil con contraseña maestra o bloqueo automático tras cinco minutos de inactividad.
- Interfaz en chino simplificado y tradicional, inglés, japonés, coreano, francés, alemán y español.

## Instalación y primeros pasos

Descarga un instalador para Windows desde [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) y sigue las instrucciones. Se instala solo para el usuario actual y no requiere permisos de administrador. Se necesita Microsoft Edge WebView2 Runtime; el instalador te ayudará a instalarlo si falta.

1. Al iniciar por primera vez, elige el idioma de la interfaz y el nivel de cifrado local. Los modos portátil y estricto requieren una contraseña maestra; guárdala en un lugar seguro.
2. Añade una cuenta mediante el proceso de inicio de sesión del proveedor o selecciona un protocolo e introduce los datos del servidor. Lo habitual es usar IMAP/SMTP; algunos proveedores exigen una contraseña de aplicación.
3. La IA y la traducción son opcionales. Configura un proveedor, un modelo o Ollama local en Ajustes.

## Privacidad y seguridad

- Los mensajes, adjuntos, borradores, credenciales de las cuentas y ajustes se cifran en el dispositivo. Esto protege los datos locales, pero no ofrece cifrado de extremo a extremo OpenPGP / S/MIME entre remitente y destinatario.
- MailMuse no puede restablecer la contraseña maestra de los modos portátil y estricto. Sin la contraseña ni una copia de seguridad, los datos cifrados no se pueden recuperar. Los mensajes y adjuntos exportados podrían no estar cifrados. Consulta [cifrado local y flujo de datos](security.md).
- Las funciones de IA y traducción solicitan consentimiento explícito antes de enviar el contenido necesario al servicio configurado. Cada proveedor determina sus propias prácticas de tratamiento y conservación.
- Los resúmenes automáticos están desactivados de forma predeterminada. La ocultación de direcciones de correo y algunos números de teléfono está activada, pero no elimina toda la información personal. Debes revisar los borradores de IA; nunca se envían automáticamente.
- Ollama ejecuta la inferencia localmente. Las solicitudes a servicios alojados van directamente al proveedor configurado. MailMuse no tiene cuentas, telemetría ni sincronización en la nube.

## Protocolos y limitaciones

- Las notificaciones push dependen del servidor. IMAP usa IDLE; EWS puede usar StreamingSubscription si está disponible y, de lo contrario, consulta periódicamente. POP3 no admite push ni sincroniza el estado de lectura del servidor.
- EWS utiliza autenticación Basic, que el servicio alojado debe permitir. Las notificaciones push de EWS también dependen de la implementación y las políticas del proveedor.
- Simple MAPI solo cubre la bandeja de entrada, requiere Outlook en este equipo y la misma arquitectura de 32 o 64 bits para Outlook y MailMuse.
- Los adjuntos tienen un límite de 20 MB por mensaje; los archivos de mensajes sin procesar, de 48 MB.
- El envío programado requiere que MailMuse siga abierto. Los envíos programados que fallen no se reintentan automáticamente.

Actualmente se distribuyen instaladores para Windows 10/11. La autenticación, las carpetas, las notificaciones y las políticas del servidor varían según el proveedor y pueden afectar a las funciones disponibles.

## Ubicación de los datos

De forma predeterminada, la carpeta de datos se encuentra junto a la aplicación. Si no se puede escribir allí, MailMuse usa la carpeta de datos de aplicaciones del usuario. Define `MAILMUSE_DATA_DIR` antes de iniciar la aplicación para elegir otra ubicación. Cierra MailMuse antes de hacer una copia de seguridad de toda la carpeta; contiene la caché de correo e información sensible. Al desinstalar la aplicación, la carpeta no se elimina automáticamente.

## Documentación y desarrollo

- [Arquitectura y funciones](architecture.md)
- [Configuración de OAuth](oauth.md)
- [Detección automática de servidores de correo](discovery.md)
- [Seguridad, cifrado y flujo de datos de IA](security.md)
- [Guía de la interfaz](ui.md)

El frontend usa módulos ES nativos en `web/`; la aplicación Rust/Tauri está en `src-tauri/`. Ejecuta estas comprobaciones:

```bash
cargo check --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
node --test web/tests/to-command.test.mjs
```

Al subir una etiqueta de versión, GitHub Actions comprueba las políticas de dependencias y crea los instaladores de Windows.

## Licencia

MIT; consulta [LICENSE](../LICENSE).