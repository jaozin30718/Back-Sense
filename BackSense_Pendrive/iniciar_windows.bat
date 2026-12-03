@echo off
setlocal
chcp 65001 >nul

set "BASE=%~dp0"
if not exist "%BASE%dados" mkdir "%BASE%dados"

if not exist "%BASE%bin\backsense_windows.exe" (
    echo ====================================================================
    echo   [AVISO] bin\backsense_windows.exe ainda nao foi compilado.
    echo   Para gerar no Windows com Rust/Cargo instalado, execute:
    echo       compilar_windows.bat
    echo   Ou copie um executavel backsense_server.exe para bin\backsense_windows.exe
    echo ====================================================================
    pause
    exit /b 1
)

echo Iniciando BackSense v2.0...
echo Ao aparecer o aviso do Firewall do Windows, clique em "Permitir acesso"
echo para liberar UDP 5005/5008/5009 e TCP 1883/8080.
echo.

start "" /b cmd /c "timeout /t 2 /nobreak >nul & start http://localhost:8080"
"%BASE%bin\backsense_windows.exe" --data-dir "%BASE%dados" %*

if errorlevel 1 (
    echo.
    echo [ERRO] O servidor foi encerrado com falha.
    pause
)

