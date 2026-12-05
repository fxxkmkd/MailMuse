# MailMuse

**Cliente de correo de escritorio de código abierto y centrado en el uso local.** Creado con Rust y Tauri v2, MailMuse guarda el correo y la configuración en tu dispositivo. Las funciones de IA usan el modelo que elijas (tu propia clave API u Ollama local); el contenido de los mensajes no pasa por ningún servidor de MailMuse.

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Deutsch](README-de.md)

[Descargar la última versión](https://github.com/fxxkmkd/MailMuse/releases/latest) · Windows 10/11 · Gratis y de código abierto

## Funciones

- Interfaz inspirada en Gmail, conversaciones agrupadas, atajos de teclado, panel de lectura plegable y búsqueda local rápida.
- Inicio de sesión con Google y Microsoft, además de IMAP/SMTP, POP3, Exchange EWS y Windows Simple MAPI.
- Sincronización en tiempo real para IMAP y Exchange, con avisos de correo nuevo.
- Borradores guardados automáticamente, firmas, alias de envío, aviso de archivos adjuntos y opción para deshacer el envío.
- Resúmenes, extracción de tareas, borradores de respuesta y búsqueda semántica con tu proveedor de IA o Ollama local.
- Traducción, lectura en voz alta y dictado con la voz del sistema.
- Contactos locales, centro de archivos adjuntos, vista previa, etiquetas de importancia y sincronización bidireccional de lectura y favoritos.

## Instalación e inicio rápido

Descarga el instalador `.exe` desde [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) y sigue los pasos. Se instala solo para el usuario actual y no requiere permisos de administrador. Necesita Microsoft Edge WebView2 Runtime; el instalador te ayudará a instalarlo si falta.

1. Añade una cuenta con Google/Microsoft o elige un proveedor e introduce tu dirección de correo y la contraseña de aplicación.
2. Opcional: configura OpenAI, Anthropic, Gemini, Ollama o un servicio compatible con la API de OpenAI en **Configuración → Modelos de IA**.
3. Lee, redacta, traduce y organiza tu correo. Las acciones de IA usan la conversación seleccionada.

## Privacidad

MailMuse no tiene sistema de cuentas, telemetría ni sincronización en la nube. El correo y las credenciales se guardan localmente. Las solicitudes de IA se envían directamente al proveedor configurado; consulta sus condiciones de privacidad antes de usarlo.

## Documentación

- [Arquitectura y funciones](architecture.md)
- [Configuración de OAuth](oauth.md)
- [Detección automática de servidores de correo](discovery.md)
- [Guía de la interfaz](ui.md)

Licencia MIT; consulta [LICENSE](../LICENSE).
