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

## Guía de uso detallada

### Sincronización y búsqueda

MailMuse agrupa los mensajes relacionados usando las cabeceras Message-ID, In-Reply-To y References; si faltan, utiliza el asunto normalizado como alternativa. Cada cuenta IMAP mantiene una conexión IDLE y sincroniza los cambios de forma incremental. Exchange usa una StreamingSubscription renovable. POP3 consulta el servidor periódicamente y no proporciona el estado de lectura del servidor. La lista carga primero metadatos ligeros y obtiene el cuerpo cuando hace falta; al desplazarte se cargan mensajes anteriores.

La búsqueda es local y admite filtros similares a Gmail: from:, subject:, has:attachment, is:unread, after: y larger:. La búsqueda semántica opcional envía al modelo configurado solo el remitente, la fecha, el asunto y un fragmento de los posibles resultados.

### Redacción y gestión del correo

El editor permite dar formato, añadir varios destinatarios y configurar firmas y alias de envío por cuenta; los borradores se guardan automáticamente. Puede avisar si el texto menciona un archivo adjunto pero no se ha seleccionado ninguno. Los mensajes enviados se pueden deshacer durante cinco segundos. Las respuestas y las respuestas a todos usan las cabeceras para determinar los destinatarios y excluyen tus propias direcciones.

El centro de archivos adjuntos reúne los elementos no insertados en línea de todos los mensajes. Puedes filtrar por nombre, abrir o guardar un archivo sin buscar primero el mensaje original. Las imágenes y los PDF se previsualizan en el panel de lectura; otros formatos se abren con una aplicación del sistema. El mensaje original se puede exportar como EML.

### Configuración de IA, traducción y voz

La IA es opcional. Elige un proveedor y un modelo en Configuración → Modelos de IA. Introduce una clave solo para los servicios que la necesiten y prueba la conexión antes de usarla. Para Ollama local, inicia el servicio en http://127.0.0.1:11434 después de descargar un modelo. La lista de modelos consulta el servicio configurado; un nombre sugerido no garantiza que el proveedor lo ofrezca.

Hay varios motores de traducción, incluidos Microsoft Edge y modelos de IA. La lectura en voz alta y el dictado usan los componentes de voz de Windows; las voces disponibles dependen de los idiomas instalados.

### Ubicación de datos, copias de seguridad y privacidad

De forma predeterminada, el perfil se guarda en la carpeta data junto al ejecutable. Define MAILMUSE_DATA_DIR antes de iniciar la aplicación para elegir otra ubicación. Cierra MailMuse y copia toda la carpeta de datos: contiene el correo local, la configuración y las credenciales. Al desinstalar la aplicación, esta carpeta se conserva. Protege las copias porque pueden contener secretos.

MailMuse no ofrece sincronización en la nube ni recuperación de cuentas. Si configuras un proveedor de IA alojado, la información limitada descrita anteriormente se envía directamente a ese proveedor y queda sujeta a sus condiciones y política de conservación. Ollama procesa los modelos localmente, aunque descargarlos requiere conexión a Internet.

### Otras limitaciones

La versión distribuida actualmente está destinada a Windows 10/11. Simple MAPI solo cubre la bandeja de entrada y Outlook y MailMuse deben tener la misma arquitectura (ambos de 32 o ambos de 64 bits). Los adjuntos tienen un límite de 20 MB por mensaje y los mensajes originales, de 48 MB. El envío programado requiere que MailMuse siga abierto; los envíos fallidos no se reintentan automáticamente.

## Notas de desarrollo

web/ contiene el frontend de módulos ES sin paso de compilación; src-tauri/ contiene la aplicación Rust/Tauri. No hace falta instalar ni empaquetar dependencias del frontend. Al publicar una etiqueta de versión se inicia el flujo que crea los instaladores de Windows, pero dicho flujo no sustituye las pruebas locales.


## Documentación

- [Arquitectura y funciones](architecture.md)
- [Configuración de OAuth](oauth.md)
- [Detección automática de servidores de correo](discovery.md)
- [Guía de la interfaz](ui.md)

Licencia MIT; consulta [LICENSE](../LICENSE).
