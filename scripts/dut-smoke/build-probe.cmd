@echo off
call "C:\Program Files\Microsoft Visual Studio\18\Professional\Common7\Tools\vsdevcmd.bat" -arch=amd64 -host_arch=amd64 -no_logo
cd /d C:\Users\markr\AppData\Local\hermes\kanban\workspaces\t_cc824765
cl /nologo /W3 /O2 /D_CRT_SECURE_NO_WARNINGS /I C:\Users\markr\localdocs\git\gitHub\VirtualSerial\inc probe-read.c /Fe:probe-read.exe /link ws2_32.lib
exit /b %ERRORLEVEL%
