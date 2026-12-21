# xrdp test server in WSL for the RDP spike and the ignored tangram-rdp tests.
#
# Starts xrdp + xrdp-sesman from the WSL distribution with their OWN configuration in a test folder:
# own TLS certificate, listening on 127.0.0.1 only, own port (never 3389), only the test user `tangramrdp`
# logs in. /etc/xrdp is NOT changed, the (disabled) systemd units are not enabled or started.
# Both run in the foreground inside one hidden wsl.exe (`-Action Start`) until `-Action Stop`.
#
# NEVER point an RDP client at port 3389 of this Windows host: that is the user's own desktop.
#
# Usage (PowerShell, from the repository root):
#   powershell -ExecutionPolicy Bypass -File scripts\test-xrdp-wsl.ps1 -Action Start [-Security tls|negotiate|rdp]
#       [-CryptLevel low|medium|high] [-SessionPolicy Default|Separate] [-Session Xorg|Xvnc]
#   cargo run -p tangram-rdp --example rdp_snapshot
#   powershell -ExecutionPolicy Bypass -File scripts\test-xrdp-wsl.ps1 -Action Stop
#
# Actions:
#   Install     install xrdp/xorgxrdp in WSL if missing (no service is enabled or started), create the test user
#   Start       Install, write the test configuration and start xrdp + sesman in a hidden wsl.exe
#   Stop        stop xrdp, sesman and every process of the test user (its X session)
#   Status      show whether it runs and on which address it listens
#   RemoveUser  Stop, delete the test user (incl. home) and the test folders
#
# Security (xrdp `security_layer`):
#   tls        TLS only (default). xrdp has no NLA/CredSSP server side: HYBRID is never selected.
#   negotiate  the client's choice among what xrdp offers (TLS or standard RDP security)
#   rdp        legacy "Standard RDP Security" (RC4) only; tangram-rdp's legacy mode
# CryptLevel (xrdp `crypt_level`, only relevant for Standard RDP Security):
#   high       128 bit, both directions (default)
#   medium     40 bit, both directions (ENCRYPTION_LEVEL_CLIENT_COMPATIBLE)
#   low        40 bit, client to server only (ENCRYPTION_LEVEL_LOW: the server's data travels unencrypted)
#
# Session (the X server of the test user's session):
#   Xorg       xorgxrdp (default). xrdp 0.10.7 with xorgxrdp 0.10.5 (kali) ends the session on every resize
#              (Display Control: `server_paint_rect_shmfd: bad geometry`).
#   Xvnc       TigerVNC's Xvnc behind xrdp's VNC module: survives resizes (Display Control becomes a VNC
#              ExtendedDesktopSize request), e.g. for the full screen of an RDP block.
#              Install adds tigervnc-standalone-server.
#
# Files:
#   WSL:      /tmp/tangram-xrdp-test       (xrdp.ini, sesman.ini, TLS key/cert, logs, run script)
#   Windows:  %TEMP%\tangram-xrdp-test     (password.txt, user.txt, port.txt, cert-sha256.txt)
#             Tests and the example read this folder (or the one in TANGRAM_XRDP_TEST_DIR).
# The password of `tangramrdp` is random and new on every Start; it is handed over in a file, never on a command line.
param(
    [ValidateSet('Install', 'Start', 'Stop', 'Status', 'RemoveUser')]
    [string]$Action = 'Start',
    [ValidateSet('tls', 'negotiate', 'rdp')]
    [string]$Security = 'tls',
    [ValidateSet('low', 'medium', 'high')]
    [string]$CryptLevel = 'high',
    # sesman session policy: Default (a second login of the test user takes over its session and the first
    # client is disconnected) or Separate (every connection gets its own session, e.g. two RDP blocks).
    [ValidateSet('Default', 'Separate')]
    [string]$SessionPolicy = 'Default',
    [ValidateSet('Xorg', 'Xvnc')]
    [string]$Session = 'Xorg',
    [string]$Distro = 'kali-linux',
    # 3389 is the Windows host's own RDP port; 3390 is used by the distro's own xrdp.ini (Win-KeX).
    [int]$Port = 3391
)

$ErrorActionPreference = 'Stop'
if ($Port -eq 3389) { throw 'port 3389 is refused: it is the RDP port of this Windows host' }
$WinDir = if ($env:TANGRAM_XRDP_TEST_DIR) { $env:TANGRAM_XRDP_TEST_DIR } else { Join-Path $env:TEMP 'tangram-xrdp-test' }
$WslDir = '/tmp/tangram-xrdp-test'
$User = 'tangramrdp'

function Invoke-Wsl([string[]]$Cmd) {
    & wsl.exe -d $Distro -u root -- @Cmd
    if ($LASTEXITCODE -ne 0) { throw "wsl failed ($LASTEXITCODE): $($Cmd[0..1] -join ' ') ..." }
}

function Get-WslPath([string]$WinPath) {
    $p = (& wsl.exe -d $Distro -u root -- wslpath -a ($WinPath -replace '\\', '/')) | Select-Object -First 1
    if ($LASTEXITCODE -ne 0 -or -not $p) { throw "wslpath failed for $WinPath" }
    return $p.Trim()
}

$InstallScript = @'
#!/bin/bash
# Runs as root inside WSL. Installs xrdp without starting or enabling its services, creates the test user.
# $1 = user, $2 = session type (Xorg or Xvnc).
set -euo pipefail
USER_NAME="$1"; SESSION="${2:-Xorg}"
# A fresh distribution has empty package lists: fetch them once before the first installation.
UPDATED=0
apt_install() {
    if [ "$UPDATED" = 0 ]; then
        DEBIAN_FRONTEND=noninteractive apt-get update
        UPDATED=1
    fi
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "$@"
}
if [ ! -x /usr/sbin/xrdp ] || [ ! -e /usr/lib/xorg/modules/drivers/xrdpdev_drv.so ]; then
    echo "installing xrdp + xorgxrdp (services are neither started nor enabled)"
    # policy-rc.d 101: package scripts must not start services during the installation.
    printf '#!/bin/sh\nexit 101\n' > /usr/sbin/policy-rc.d
    chmod 755 /usr/sbin/policy-rc.d
    trap 'rm -f /usr/sbin/policy-rc.d' EXIT
    apt_install xrdp xorgxrdp
    systemctl disable xrdp xrdp-sesman >/dev/null 2>&1 || true
fi
if [ "$SESSION" = Xvnc ] && ! command -v Xvnc >/dev/null; then
    apt_install tigervnc-standalone-server
fi
for b in xsetroot xeyes; do
    command -v "$b" >/dev/null || apt_install x11-apps x11-xserver-utils
done
# The clipboard test (tests/wsl_xrdp.rs) sets and reads the X selection with xclip.
command -v xclip >/dev/null || apt_install xclip
# Lock files of X servers that no longer run make sesman skip display numbers.
for l in /tmp/.X1[0-9]-lock /tmp/.X2[0-9]-lock; do
    [ -f "$l" ] && ! kill -0 "$(tr -d ' ' < "$l")" 2>/dev/null && rm -f "$l"
done
if ! id "$USER_NAME" >/dev/null 2>&1; then
    useradd -m -s /bin/bash -c "tangram RDP test user" "$USER_NAME"
fi
# A small, deterministic X session: plain background, xeyes (follows the pointer: motion tests),
# a terminal if one is installed (typing tests), otherwise xlogo. Ending the last client ends the session.
cat > "/home/$USER_NAME/startwm.sh" <<'EOS'
#!/bin/sh
xsetroot -solid '#1e5080'
xeyes -geometry 240x160+20+20 &
if command -v qterminal >/dev/null; then exec qterminal; fi
exec xlogo -geometry 300x300+300+40
EOS
chmod 755 "/home/$USER_NAME/startwm.sh"
chown "$USER_NAME:$USER_NAME" "/home/$USER_NAME/startwm.sh"
echo "install ok: user $USER_NAME"
'@

$SetupScript = @'
#!/bin/bash
# Runs as root inside WSL. $1 = Windows test folder (WSL path), $2 = port, $3 = security layer, $4 = user,
# $5 = crypt level, $6 = sesman session policy, $7 = session type (Xorg or Xvnc).
# The password comes in "$WIN/password.in" (the caller deletes it right after).
set -euo pipefail
WIN="$1"; PORT="$2"; SEC="$3"; USER_NAME="$4"; CRYPT="${5:-high}"; POLICY="${6:-Default}"; SESSION="${7:-Xorg}"
DIR=/tmp/tangram-xrdp-test
mkdir -p "$DIR"
chmod 755 "$DIR"
tr -d '\r\n' < "$WIN/password.in" | sed "s/^/$USER_NAME:/" | chpasswd
rm -rf "/run/faillock/$USER_NAME"
# Own self-signed certificate (generated once), readable by the xrdp runtime user.
if [ ! -f "$DIR/cert.pem" ]; then
    openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj /CN=tangram-xrdp-test \
        -keyout "$DIR/key.pem" -out "$DIR/cert.pem" 2>/dev/null
fi
chown root:xrdp "$DIR/key.pem" "$DIR/cert.pem"
chmod 640 "$DIR/key.pem"
chmod 644 "$DIR/cert.pem"
openssl x509 -in "$DIR/cert.pem" -outform DER | sha256sum | cut -d' ' -f1 > "$WIN/cert-sha256.txt"
cat > "$DIR/xrdp.ini" <<EOF
[Globals]
ini_version=1
fork=true
port=tcp://127.0.0.1:$PORT
runtime_user=xrdp
runtime_group=xrdp
tcp_nodelay=true
tcp_keepalive=true
security_layer=$SEC
crypt_level=$CRYPT
certificate=$DIR/cert.pem
key_file=$DIR/key.pem
ssl_protocols=TLSv1.2, TLSv1.3
autorun=$SESSION
allow_channels=true
allow_multimon=true
bitmap_cache=true
bitmap_compression=true
bulk_compression=true
max_bpp=32
new_cursors=true
use_fastpath=both

[Logging]
LogFile=$DIR/xrdp.log
LogLevel=INFO
EnableSyslog=false

[Channels]
rdpdr=false
rdpsnd=false
drdynvc=true
cliprdr=true
rail=false
xrdpvr=false

[Xorg]
name=Xorg
lib=libxup.so
username=ask
password=ask
port=-1
code=20

[Xvnc]
name=Xvnc
lib=libvnc.so
username=ask
password=ask
ip=127.0.0.1
port=-1
EOF
# sesman: the distro's file with own logging; it listens on the default socket (/run/xrdp/sesman.socket).
sed -e "s|^LogFile=.*|LogFile=$DIR/sesman.log|" -e 's|^EnableSyslog=.*|EnableSyslog=false|'     -e "s|^Policy=.*|Policy=$POLICY|" \
    /etc/xrdp/sesman.ini > "$DIR/sesman.ini"
# Foreground runner (kept alive by the hidden wsl.exe): sesman in the background, xrdp in the foreground.
cat > "$DIR/run.sh" <<EOF
#!/bin/bash
mkdir -p /run/xrdp/sockdir
chown root:xrdp /run/xrdp; chmod 775 /run/xrdp
chmod 3777 /run/xrdp/sockdir
/usr/sbin/xrdp-sesman --nodaemon --config $DIR/sesman.ini &
echo \$! > $DIR/sesman.pid
sleep 0.5
echo \$\$ > $DIR/run.pid
exec /usr/sbin/xrdp --nodaemon --config $DIR/xrdp.ini
EOF
chmod 755 "$DIR/run.sh"
echo "setup ok: port $PORT, security_layer=$SEC, config $DIR/xrdp.ini"
'@

function Write-Script([string]$Name, [string]$Text) {
    New-Item -ItemType Directory -Force $WinDir | Out-Null
    $path = Join-Path $WinDir $Name
    [IO.File]::WriteAllText($path, ($Text -replace "`r`n", "`n"))
}

function Install-TestServer {
    Write-Script 'install.sh' $InstallScript
    $wslWin = Get-WslPath $WinDir
    Invoke-Wsl @('bash', "$wslWin/install.sh", $User, $Session)
}

function Initialize-TestServer {
    Install-TestServer
    Write-Script 'setup.sh' $SetupScript
    # Random password, new on every start; never a real credential. It reaches WSL in a file deleted right
    # after the setup (not on a command line, where `ps` would show it).
    $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
    $bytes = New-Object byte[] 18
    $rng.GetBytes($bytes)
    $password = ([Convert]::ToBase64String($bytes) -replace '[+/=]', 'x')
    $passIn = Join-Path $WinDir 'password.in'
    [IO.File]::WriteAllText($passIn, $password)
    $wslWin = Get-WslPath $WinDir
    try {
        Invoke-Wsl @('bash', "$wslWin/setup.sh", $wslWin, "$Port", $Security, $User, $CryptLevel, $SessionPolicy, $Session)
    } finally {
        Remove-Item -Force -ErrorAction SilentlyContinue $passIn
    }
    [IO.File]::WriteAllText((Join-Path $WinDir 'password.txt'), $password)
    [IO.File]::WriteAllText((Join-Path $WinDir 'user.txt'), $User)
    [IO.File]::WriteAllText((Join-Path $WinDir 'port.txt'), "$Port")
    [IO.File]::WriteAllText((Join-Path $WinDir 'security.txt'), $Security)
    [IO.File]::WriteAllText((Join-Path $WinDir 'crypt-level.txt'), $CryptLevel)
    [IO.File]::WriteAllText((Join-Path $WinDir 'session.txt'), $Session)
}

function Test-Running {
    & wsl.exe -d $Distro -u root -- sh -c "test -f $WslDir/run.pid && kill -0 `$(cat $WslDir/run.pid 2>/dev/null) 2>/dev/null"
    return ($LASTEXITCODE -eq 0)
}

function Test-ForeignSesman {
    # A sesman that is not ours (e.g. the distro's service or Win-KeX) owns the default socket: refuse to start.
    & wsl.exe -d $Distro -u root -- sh -c "pgrep -x xrdp-sesman >/dev/null || pgrep -x xrdp >/dev/null"
    return ($LASTEXITCODE -eq 0)
}

switch ($Action) {
    'Install' {
        Install-TestServer
    }
    'Start' {
        if (Test-Running) { Write-Host 'test xrdp already running'; break }
        if (Test-ForeignSesman) { throw 'another xrdp/xrdp-sesman runs in WSL (service or Win-KeX?): stop it first' }
        Initialize-TestServer
        $p = Start-Process -FilePath 'wsl.exe' -WindowStyle Hidden -PassThru -ArgumentList @(
            '-d', $Distro, '-u', 'root', '--', '/bin/bash', "$WslDir/run.sh")
        [IO.File]::WriteAllText((Join-Path $WinDir 'wsl-process.txt'), "$($p.Id)")
        for ($i = 0; $i -lt 50; $i++) {
            Start-Sleep -Milliseconds 200
            try {
                $c = New-Object Net.Sockets.TcpClient
                $c.Connect('127.0.0.1', $Port); $c.Close()
                Write-Host "test xrdp listening on 127.0.0.1:$Port (security_layer=$Security, session $Session, files: $WinDir)"
                exit 0
            } catch { }
        }
        throw "xrdp does not answer on 127.0.0.1:$Port (WSL localhost forwarding? log: $WslDir/xrdp.log)"
    }
    'Stop' {
        # xrdp, sesman, then every process of the test user (Xorg, window manager, chansrv).
        & wsl.exe -d $Distro -u root --exec sh -c "for f in run sesman; do test -f $WslDir/`$f.pid && kill `$(cat $WslDir/`$f.pid) 2>/dev/null; rm -f $WslDir/`$f.pid; done; pkill -f '[c]onfig $WslDir/' 2>/dev/null; id $User >/dev/null 2>&1 && pkill -KILL -u $User 2>/dev/null; true"
        $pidFile = Join-Path $WinDir 'wsl-process.txt'
        if (Test-Path $pidFile) {
            $id = [int](Get-Content $pidFile)
            try { Stop-Process -Id $id -ErrorAction Stop } catch { }
            Remove-Item $pidFile -Force
        }
        Write-Host 'test xrdp stopped'
    }
    'Status' {
        if (Test-Running) { Write-Host 'test xrdp running' } else { Write-Host 'test xrdp not running' }
        & wsl.exe -d $Distro -u root -- sh -c "ss -ltnp | grep -E 'xrdp' || true"
    }
    'RemoveUser' {
        & $PSCommandPath -Action Stop -Distro $Distro -Port $Port
        & wsl.exe -d $Distro -u root --exec sh -c "if id $User >/dev/null 2>&1; then pkill -KILL -u $User 2>/dev/null; sleep 0.3; userdel -r $User 2>/dev/null; fi; rm -rf /run/faillock/$User $WslDir; ! id $User >/dev/null 2>&1"
        if ($LASTEXITCODE -ne 0) { throw "cleanup in WSL failed ($LASTEXITCODE)" }
        if (Test-Path $WinDir) { Remove-Item -Recurse -Force $WinDir }
        Write-Host "test user $User and test folders removed"
    }
}
