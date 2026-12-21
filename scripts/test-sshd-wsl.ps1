# OpenSSH test server in WSL for the ignored tangram-ssh tests.
#
# Starts `sshd` from the WSL distribution with its OWN configuration in a test folder:
# own host keys, ListenAddress 127.0.0.1, own port, own AuthorizedKeysFile, only the test user
# `tangramtest` may log in. /etc/ssh/sshd_config is NOT touched, no service, no autostart.
# sshd runs in the foreground (-D) inside WSL; `-Action Start` keeps it running in a hidden
# wsl.exe until `-Action Stop`.
#
# Usage (PowerShell, from the repository root):
#   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
#   cargo test -p tangram-ssh --test wsl_sshd -- --ignored --test-threads=1
#   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#
# Actions:
#   Start       set up (if needed) and start sshd in the background (hidden wsl.exe)
#   Run         set up and run sshd in the foreground of this console (Ctrl+C stops it)
#   Stop        stop the test sshd
#   Status      show whether it runs
#   KillHelpers end the `tangram-helper` processes (incl. session daemons) of the test users in the test
#               distribution. Never automatic: use it at the end of a check with durable sessions, and only when
#               no other check currently has a session to the test sshd (it would be cut off)
#   RemoveUser  stop sshd, delete all test users (incl. homes), the sudoers file and the test folders
#
# Files:
#   WSL:      /tmp/tangram-sshd-test       (sshd_config, host keys, authorized_keys, pid file)
#   Windows:  %TEMP%\tangram-sshd-test     (client test keys, host public keys, password.txt)
#             The tests read this folder (or the one in TANGRAM_SSHD_TEST_DIR).
#
# Setup needs root in WSL (`wsl -u root`): it installs openssh-server if missing and creates the
# test users with random passwords (new on every Start, handed over in a file, never on a command line):
#   tangramtest    login user without sudo rights (the older tests; `su` path)
#   tangramsudo    login user, sudo with password                               ("run as")
#   tangramnopw    login user, sudo NOPASSWD
#   tangramlimit   login user, sudo only for /usr/bin/id as root, with password
#   tangramtty     login user, sudo with password but `requiretty`
#   tangramtarget  target user only (no SSH login), home 0750, ~/secret.txt (0600) only it can read
# The sudo rules live in /etc/sudoers.d/tangram-test (checked with visudo). A root-only file for the run-as
# tests is /tmp/tangram-sshd-test/root-only.txt (0600 root). Passwords: %TEMP%\tangram-sshd-test\password.txt
# (tangramtest) and password-<user>.txt (the others). To undo everything:
#   scripts\test-sshd-wsl.ps1 -Action RemoveUser
# (deletes all users above with their homes, the sudoers file, /tmp/tangram-sshd-test and the Windows folder)
param(
    [ValidateSet('Start', 'Run', 'Stop', 'Status', 'KillHelpers', 'RemoveUser')]
    [string]$Action = 'Start',
    [string]$Distro = 'kali-linux',
    [int]$Port = 2222
)

$ErrorActionPreference = 'Stop'
$WinDir = if ($env:TANGRAM_SSHD_TEST_DIR) { $env:TANGRAM_SSHD_TEST_DIR } else { Join-Path $env:TEMP 'tangram-sshd-test' }
$WslDir = '/tmp/tangram-sshd-test'
# All test users (keep in sync with LOGIN_USERS in the setup script; tangramtarget has no SSH login).
$AllUsers = @('tangramtest', 'tangramsudo', 'tangramnopw', 'tangramlimit', 'tangramtty', 'tangramtarget')

function Invoke-Wsl([string[]]$Cmd) {
    & wsl.exe -d $Distro -u root -- @Cmd
    if ($LASTEXITCODE -ne 0) { throw "wsl failed ($LASTEXITCODE): $($Cmd[0..1] -join ' ') ..." }
}

function Get-WslPath([string]$WinPath) {
    $p = (& wsl.exe -d $Distro -u root -- wslpath -a ($WinPath -replace '\\', '/')) | Select-Object -First 1
    if ($LASTEXITCODE -ne 0 -or -not $p) { throw "wslpath failed for $WinPath" }
    return $p.Trim()
}

$SetupScript = @'
#!/bin/bash
# Runs as root inside WSL. $1 = Windows test folder (WSL path), $2 = port.
# The passwords come in "$WIN/passwords.in" (user:password lines; the caller deletes it right after).
set -euo pipefail
WIN="$1"; PORT="$2"
DIR=/tmp/tangram-sshd-test
LOGIN_USERS="tangramtest tangramsudo tangramnopw tangramlimit tangramtty"
SUDOERS=/etc/sudoers.d/tangram-test
if [ ! -x /usr/sbin/sshd ]; then
    echo "installing openssh-server (no service is enabled or started)"
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends openssh-server
fi
mkdir -p "$DIR/authorized_keys" /run/sshd
chmod 755 "$DIR"
for t in ed25519 ecdsa rsa; do
    [ -f "$DIR/ssh_host_${t}_key" ] || ssh-keygen -q -t "$t" -N '' -C tangram-test-host -f "$DIR/ssh_host_${t}_key"
done
for u in $LOGIN_USERS tangramtarget; do
    if ! id "$u" >/dev/null 2>&1; then
        useradd -m -s /bin/bash -c "tangram SSH test user" "$u"
    fi
done
tr -d '\r' < "$WIN/passwords.in" | chpasswd
# Target user of the run-as tests: home 0750, a file only it can read; a file only root can read.
chmod 750 /home/tangramtarget
printf 'tangram-runas-target\n' > /home/tangramtarget/secret.txt
chown tangramtarget:tangramtarget /home/tangramtarget/secret.txt
chmod 600 /home/tangramtarget/secret.txt
printf 'tangram-runas-root\n' > "$DIR/root-only.txt"
chown root:root "$DIR/root-only.txt"
chmod 600 "$DIR/root-only.txt"
# sudo rules of the run-as tests (own file, validated before it is put in place).
TMP_SUDOERS=$(mktemp)
cat > "$TMP_SUDOERS" <<'EOS'
# tangram test users (scripts/test-sshd-wsl.ps1); removed by -Action RemoveUser
tangramsudo ALL=(ALL:ALL) ALL
tangramnopw ALL=(ALL:ALL) NOPASSWD: ALL
tangramlimit ALL=(root) /usr/bin/id
Defaults:tangramtty requiretty
tangramtty ALL=(ALL:ALL) ALL
EOS
chmod 440 "$TMP_SUDOERS"
visudo -c -q -f "$TMP_SUDOERS"
mv -f "$TMP_SUDOERS" "$SUDOERS"
visudo -c -q
# Old failure counters and sudo time stamps of the test users.
for u in $LOGIN_USERS; do rm -rf "/run/faillock/$u" "/run/sudo/ts/$u"; done
# Client keys for the tests (generated once).
[ -f "$WIN/id_ed25519" ] || ssh-keygen -q -t ed25519 -N '' -C tangram-test -f "$WIN/id_ed25519"
[ -f "$WIN/id_rsa" ] || ssh-keygen -q -t rsa -b 3072 -N '' -C tangram-test -f "$WIN/id_rsa"
[ -f "$WIN/id_ecdsa" ] || ssh-keygen -q -t ecdsa -b 256 -N '' -C tangram-test -f "$WIN/id_ecdsa"
[ -f "$WIN/id_ed25519_enc" ] || ssh-keygen -q -t ed25519 -N 'tangram-test-passphrase' -C tangram-test -f "$WIN/id_ed25519_enc"
for u in $LOGIN_USERS; do
    cat "$WIN/id_ed25519.pub" "$WIN/id_rsa.pub" "$WIN/id_ecdsa.pub" "$WIN/id_ed25519_enc.pub" > "$DIR/authorized_keys/$u"
    chmod 644 "$DIR/authorized_keys/$u"
done
for t in ed25519 ecdsa rsa; do cp "$DIR/ssh_host_${t}_key.pub" "$WIN/host_${t}.pub"; done
cat > "$DIR/sshd_config" <<EOF
Port $PORT
ListenAddress 127.0.0.1
HostKey $DIR/ssh_host_ed25519_key
HostKey $DIR/ssh_host_ecdsa_key
HostKey $DIR/ssh_host_rsa_key
PidFile $DIR/sshd.pid
AuthorizedKeysFile $DIR/authorized_keys/%u
StrictModes no
AllowUsers $LOGIN_USERS
PermitRootLogin no
PubkeyAuthentication yes
PasswordAuthentication yes
KbdInteractiveAuthentication yes
UsePAM yes
AllowTcpForwarding yes
AcceptEnv LANG LC_* TANGRAM_*
PrintMotd no
LogLevel VERBOSE
EOF
/usr/sbin/sshd -t -f "$DIR/sshd_config"
echo "setup ok: port $PORT, config $DIR/sshd_config"
'@

function Initialize-TestServer {
    New-Item -ItemType Directory -Force $WinDir | Out-Null
    $script = Join-Path $WinDir 'setup.sh'
    [IO.File]::WriteAllText($script, ($SetupScript -replace "`r`n", "`n"))
    # Random passwords for the test users, new on every start; never real credentials. They reach WSL in a
    # file deleted right after the setup (not on a command line, where `ps` would show them).
    $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
    $passwords = @{}
    $lines = foreach ($u in $AllUsers) {
        $bytes = New-Object byte[] 18
        $rng.GetBytes($bytes)
        $passwords[$u] = ([Convert]::ToBase64String($bytes) -replace '[+/=]', 'x')
        "${u}:$($passwords[$u])"
    }
    $passIn = Join-Path $WinDir 'passwords.in'
    [IO.File]::WriteAllText($passIn, (($lines -join "`n") + "`n"))
    $wslWin = Get-WslPath $WinDir
    try {
        Invoke-Wsl @('bash', "$wslWin/setup.sh", $wslWin, "$Port")
    } finally {
        Remove-Item -Force -ErrorAction SilentlyContinue $passIn
    }
    [IO.File]::WriteAllText((Join-Path $WinDir 'password.txt'), $passwords['tangramtest'])
    foreach ($u in $AllUsers) {
        if ($u -ne 'tangramtest') {
            [IO.File]::WriteAllText((Join-Path $WinDir "password-$u.txt"), $passwords[$u])
        }
    }
    [IO.File]::WriteAllText((Join-Path $WinDir 'port.txt'), "$Port")
}

function Test-Running {
    & wsl.exe -d $Distro -u root -- sh -c "test -f $WslDir/sshd.pid && kill -0 `$(cat $WslDir/sshd.pid 2>/dev/null) 2>/dev/null"
    return ($LASTEXITCODE -eq 0)
}

switch ($Action) {
    'Start' {
        if (Test-Running) { Write-Host 'test sshd already running'; break }
        Initialize-TestServer
        $p = Start-Process -FilePath 'wsl.exe' -WindowStyle Hidden -PassThru -ArgumentList @(
            '-d', $Distro, '-u', 'root', '--', '/usr/sbin/sshd', '-D', '-e', '-f', "$WslDir/sshd_config")
        [IO.File]::WriteAllText((Join-Path $WinDir 'wsl-process.txt'), "$($p.Id)")
        for ($i = 0; $i -lt 50; $i++) {
            Start-Sleep -Milliseconds 200
            try {
                $c = New-Object Net.Sockets.TcpClient
                $c.Connect('127.0.0.1', $Port); $c.Close()
                Write-Host "test sshd listening on 127.0.0.1:$Port (files: $WinDir)"
                exit 0
            } catch { }
        }
        throw "sshd does not answer on 127.0.0.1:$Port (WSL localhost forwarding?)"
    }
    'Run' {
        Initialize-TestServer
        Write-Host "running sshd in the foreground on 127.0.0.1:$Port - Ctrl+C stops it"
        & wsl.exe -d $Distro -u root -- /usr/sbin/sshd -D -e -f "$WslDir/sshd_config"
    }
    'Stop' {
        & wsl.exe -d $Distro -u root -- sh -c "test -f $WslDir/sshd.pid && kill `$(cat $WslDir/sshd.pid) 2>/dev/null; rm -f $WslDir/sshd.pid"
        $pidFile = Join-Path $WinDir 'wsl-process.txt'
        if (Test-Path $pidFile) {
            $id = [int](Get-Content $pidFile)
            try { Stop-Process -Id $id -ErrorAction Stop } catch { }
            Remove-Item $pidFile -Force
        }
        Write-Host 'test sshd stopped'
    }
    'Status' {
        if (Test-Running) { Write-Host 'test sshd running' } else { Write-Host 'test sshd not running' }
    }
    'KillHelpers' {
        # Only processes named exactly `tangram-helper` of the test users (`-x`, `-u`); lists them first.
        $users = $AllUsers -join ' '
        & wsl.exe -d $Distro -u root --exec sh -c "n=0; for u in $users; do id `$u >/dev/null 2>&1 || continue; for p in `$(pgrep -u `$u -x tangram-helper); do echo killing tangram-helper of `$u pid `$p; kill `$p 2>/dev/null; n=`$((n+1)); done; done; sleep 1; for u in $users; do id `$u >/dev/null 2>&1 || continue; pkill -KILL -u `$u -x tangram-helper 2>/dev/null; done; echo helpers ended: `$n"
        if ($LASTEXITCODE -ne 0) { throw "KillHelpers in WSL failed ($LASTEXITCODE)" }
    }
    'RemoveUser' {
        & $PSCommandPath -Action Stop -Distro $Distro -Port $Port
        $users = $AllUsers -join ' '
        # Processes of the test users first (userdel refuses a user with running processes), then users with
        # homes, the sudoers file, failure counters and sudo time stamps; visudo checks what is left.
        # `--exec`: no login shell in between that would expand `$u` before the loop runs.
        & wsl.exe -d $Distro -u root --exec sh -c "for u in $users; do if id `$u >/dev/null 2>&1; then pkill -KILL -u `$u 2>/dev/null; sleep 0.2; userdel -r `$u 2>/dev/null; fi; rm -rf /run/faillock/`$u /run/sudo/ts/`$u; done; { rm -f /etc/sudoers.d/tangram-test && visudo -c -q && rm -rf $WslDir; } || exit 1; left=; for u in $users; do id `$u >/dev/null 2>&1 && left=`$left,`$u; done; [ x`$left = x ] || { echo users still present: `$left; exit 1; }"
        if ($LASTEXITCODE -ne 0) { throw "cleanup in WSL failed ($LASTEXITCODE)" }
        if (Test-Path $WinDir) { Remove-Item -Recurse -Force $WinDir }
        Write-Host "test users ($users), sudoers file and test folders removed"
    }
}
