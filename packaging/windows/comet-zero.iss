; Installer script for Inno Setup 6. Run `cargo build --release -p comet-zero`,
; then `iscc packaging\windows\comet-zero.iss`.
;
; UNTESTED: nobody has run this yet, and the browser has not been built on
; Windows. Servo needs ANGLE's libEGL.dll and libGLESv2.dll beside the program.

#define Version "0.1.0"

[Setup]
AppName=Comet Zero
AppVersion={#Version}
DefaultDirName={autopf}\Comet Zero
DefaultGroupName=Comet Zero
PrivilegesRequired=lowest
OutputDir=..\..\dist
OutputBaseFilename=comet-zero-{#Version}-setup
Compression=lzma2
SolidCompression=yes
ArchitecturesInstallIn64BitMode=x64compatible

[Files]
Source: "..\..\target\release\comet-zero.exe"; DestDir: "{app}"
Source: "..\..\target\release\*.dll"; DestDir: "{app}"; Flags: skipifsourcedoesntexist
Source: "..\..\LICENSE"; DestDir: "{app}"

[Icons]
Name: "{group}\Comet Zero"; Filename: "{app}\comet-zero.exe"
Name: "{group}\Comet Zero (Private)"; Filename: "{app}\comet-zero.exe"; Parameters: "--private"
