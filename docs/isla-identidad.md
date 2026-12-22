# Identidad de paquete para las notificaciones de Pixel Isla

## Para qué sirve

Windows restringe la API `UserNotificationListener` a procesos que cuentan con **identidad de paquete** (MSIX / paquete con ubicación externa). Sin esa identidad, Pixel Isla no puede leer las notificaciones del centro de actividades de Windows:

- Sin identidad, la isla funciona con normalidad (música, HUD de volumen/teclas/Bluetooth, límites de IA, API local `/notify` y el historial de avisos propios), pero no muestra notificaciones de otras aplicaciones de Windows y no arranca el hilo de escucha.
- Con identidad registrada, la pestaña de notificaciones puede solicitar permiso a Windows y reflejar las notificaciones nuevas en la isla.

## Qué cambia en el equipo

El script [`scripts/register-island-identity.ps1`](../scripts/register-island-identity.ps1) realiza cambios **únicamente en la cuenta del usuario actual** (no necesita elevación de administrador) y siempre pide confirmación antes de modificar nada:

1. Crea un certificado autofirmado de firma de código con sujeto `CN=Pixel Isla (local)` en `Cert:\CurrentUser\My`.
2. Importa su parte pública en `Cert:\CurrentUser\TrustedPeople` para que Windows acepte la firma local del paquete.
3. Empaqueta y firma temporalmente [`packaging/identity/AppxManifest.xml`](../packaging/identity/AppxManifest.xml) (`PixelIsla.App`) usando `MakeAppx.exe` y `SignTool.exe` del Windows SDK.
4. Registra el paquete con `Add-AppxPackage -ExternalLocation` apuntando a la carpeta donde está `pixel-isla.exe`.

Requisitos previos: tener instaladas las herramientas `MakeAppx.exe` y `SignTool.exe` del Windows 10/11 SDK. Si faltan, el script avisa y sale sin tocar nada. Pixel Isla tiene que estar cerrado (`pixel-isla.exe --quit`).

La clave privada del certificado no se puede exportar. Si el registro falla a medias, el script elimina el certificado que acababa de crear.

## Cómo registrarlo

Ejecuta desde la raíz del repositorio indicando la carpeta exacta que contiene `pixel-isla.exe` (por ejemplo, `.\target\release`):

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\register-island-identity.ps1 -ExeFolder .\target\release
```

Después reinicia `pixel-isla.exe` para que Windows asocie la identidad al proceso. Al abrir la pestaña de notificaciones por primera vez, Windows te pedirá confirmación para conceder acceso.

## Si cambia la carpeta del ejecutable

La identidad de paquete queda vinculada a la carpeta exacta pasada en `-ExeFolder`. Si mueves `pixel-isla.exe` a otra ruta (por ejemplo, al pasar de `target\debug` a `target\release` o a una carpeta de instalación distinta), debes volver a ejecutar el script indicando la nueva carpeta. El script desregistra el paquete anterior automáticamente antes de registrar el nuevo.

## Cómo deshacerlo

Para eliminar por completo el paquete registrado, los certificados locales y su clave privada:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\register-island-identity.ps1 -Unregister
```

Reinicia `pixel-isla.exe` después de desregistrar para volver a ejecutarlo sin identidad.

## Si no llega ninguna notificación

Hay aplicaciones de escritorio en las que Windows concede el acceso pero rechaza la suscripción («Element not found», 0x80070490). En ese caso la pestaña no muestra ningún error y la causa queda en el registro (`%APPDATA%\PixelIsla\pixel-isla.log`).
