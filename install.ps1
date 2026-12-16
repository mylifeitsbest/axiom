# Установка Axiom на Windows одной командой (PowerShell):
#   irm https://raw.githubusercontent.com/mylifeitsbest/axiom/main/install.ps1 | iex
#
# Скачивает последний релиз, проверяет SHA256, ставит в %LOCALAPPDATA%\Programs\Axiom
# (без прав администратора) и запускает Axiom.
#
# Бета-версия (каждый коммит в main, до выхода версии) — по заявке, с ключом копии
# Axiom, чью заявку одобрили:
#   $env:AXIOM_BETA='<ключ>'; irm https://raw.githubusercontent.com/mylifeitsbest/axiom/main/install.ps1 | iex
# Дальше новые бета-версии Axiom предлагает сам.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$beta = $env:AXIOM_BETA -and $env:AXIOM_BETA -notin @('0', 'no', 'false')
if ($beta -and $env:AXIOM_BETA -notmatch '^[0-9a-f]{32}$') {
    throw 'Бета-версии — по заявке. Подайте её в Axiom: Настройки → Система → «Бета-тест». Когда её одобрят, Axiom включит бету сам.'
}
$headers = @{}
$base = if ($beta) {
    $headers['Authorization'] = "Bearer $($env:AXIOM_BETA)"
    'https://179-254-172-240.sslip.io/b'
} else {
    'https://github.com/mylifeitsbest/axiom/releases/latest/download'
}
$name = 'Axiom-windows-x64.exe'
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("axiom-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null

try {
    Write-Host $(if ($beta) { 'Скачиваю бета-версию Axiom...' } else { 'Скачиваю Axiom...' })
    # Вместо страницы ошибки GitHub целиком — одна понятная строка.
    function Get-File($url, $out) {
        try { Invoke-WebRequest $url -OutFile $out -UseBasicParsing -Headers $headers }
        catch {
            # На 404 GitHub (или прокси) иногда просто рвёт соединение — кода ответа нет.
            $code = [int]$_.Exception.Response.StatusCode
            if ($beta -and $code -in 401, 403) { throw 'Сервер беты не пустил с этим ключом: заявку ещё не одобрили или доступ отозван.' }
            if ($beta) { throw "Бета-версия не скачалась: её ещё нет или нет связи с сервером. Попробуйте позже. ($($_.Exception.Message))" }
            if ($code -eq 404) { throw "Файл не найден на GitHub: $url" }
            throw "Не удалось скачать $url — проверьте интернет или прокси. ($($_.Exception.Message))"
        }
    }
    Get-File "$base/$name" "$tmp\$name"
    Get-File "$base/SHA256SUMS.txt" "$tmp\SHA256SUMS.txt"

    $line = Get-Content "$tmp\SHA256SUMS.txt" | Where-Object { $_ -match ("\s" + [regex]::Escape($name) + '$') }
    $expected = ("$line" -split '\s+')[0]
    $actual = (Get-FileHash "$tmp\$name" -Algorithm SHA256).Hash.ToLower()
    if (-not $expected -or $expected -ne $actual) {
        $hint = if ($beta) { ' Если сборка как раз обновлялась, запустите установку ещё раз через пару минут.' } else { '' }
        throw "Контрольная сумма не совпала: файл повреждён или подменён.$hint"
    }

    Write-Host 'Устанавливаю...'
    # Метка «скачано из интернета» (если её поставил прокси или антивирус) иначе
    # переехала бы на установленную копию, и Windows спрашивала бы «Не удаётся
    # проверить издателя» на каждом запуске.
    Unblock-File "$tmp\$name" -ErrorAction SilentlyContinue
    Start-Process -FilePath "$tmp\$name" -ArgumentList '--install' -Wait
    $exe = Join-Path $env:LOCALAPPDATA 'Programs\Axiom\axiom.exe'
    if (-not (Test-Path $exe) -or (Get-FileHash $exe -Algorithm SHA256).Hash.ToLower() -ne $actual) {
        throw 'Не удалось заменить axiom.exe. Закройте Axiom и запустите установку ещё раз.'
    }
    if ($beta) {
        # Ключ беты — в профиль Axiom (src/update/beta.rs): иначе бета-сборка без ключа
        # вернулась бы на обычную версию.
        $profileDir = Join-Path $env:LOCALAPPDATA 'Axiom\data'
        New-Item -ItemType Directory -Force -Path $profileDir | Out-Null
        $json = '{"token":"' + $env:AXIOM_BETA + '","status":"approved"}'
        [IO.File]::WriteAllText((Join-Path $profileDir 'beta.json'), $json)
    }
    Unblock-File $exe -ErrorAction SilentlyContinue
    Write-Host "Готово: $exe"
    Write-Host 'Что Axiom отправляет сам и как это выключить: https://github.com/mylifeitsbest/axiom/blob/main/PRIVACY.md'
    Start-Process $exe
}
finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
