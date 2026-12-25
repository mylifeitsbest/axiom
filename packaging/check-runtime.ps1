# Исполняемый файл распространяется отдельно, в том числе без установщика.
param([string]$Exe = 'target/release/axiom.exe')
$ErrorActionPreference = 'Stop'
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$dumpbin = & $vswhere -latest -products '*' -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1
if (!$dumpbin) { throw 'dumpbin.exe не найден' }
$deps = & $dumpbin /nologo /dependents $Exe
if ($LASTEXITCODE -ne 0) { throw 'Не удалось прочитать импорты exe' }
$deps
if ($deps -match '^\s*(vcruntime|msvcp|concrt)\d+.*\.dll\s*$') {
    throw 'Для запуска Axiom по-прежнему требуется Visual C++ Redistributable'
}
