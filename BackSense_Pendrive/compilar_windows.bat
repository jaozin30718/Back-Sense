@echo off
setlocal
chcp 65001 >nul

where cargo >nul 2>&1
if errorlevel 1 (
    echo [ERRO] Cargo/Rust nao encontrado no PATH.
    echo Instale o Rust via https://rustup.rs/ e tente novamente.
    pause
    exit /b 1
)

set "BASE=%~dp0"
set "SRC=%BASE%..\07_BackSense"

if not exist "%SRC%\Cargo.toml" (
    echo [ERRO] Pasta do codigo-fonte nao encontrada em: %SRC%
    echo Execute este script estando dentro da pasta do projeto ao lado de 07_BackSense.
    pause
    exit /b 1
)

if not exist "%BASE%bin" mkdir "%BASE%bin"

echo Compilando BackSense v2.0 para Windows (--release)...
pushd "%SRC%"
cargo build --release
if errorlevel 1 (
    popd
    echo [ERRO] Falha na compilacao.
    pause
    exit /b 1
)
copy /y "target\release\backsense_server.exe" "%BASE%bin\backsense_windows.exe" >nul
popd

echo.
echo [OK] Executavel gerado em: %BASE%bin\backsense_windows.exe
pause

