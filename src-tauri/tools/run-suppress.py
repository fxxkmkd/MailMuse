"""Run an executable with hard-error popups suppressed and print its exit code.

Windows raises a modal system dialog for loader failures (missing DLL, missing
entry point); SetErrorMode(SEM_FAILCRITICALERRORS) turns those into a plain
non-zero exit so they can be observed non-interactively.
"""
import ctypes
import subprocess
import sys

SEM_FAILCRITICALERRORS = 0x0001
ctypes.windll.kernel32.SetErrorMode(SEM_FAILCRITICALERRORS)

exe = sys.argv[1]
args = sys.argv[2:]
proc = subprocess.run([exe, *args], capture_output=True, text=True, errors="replace", timeout=300)
code = proc.returncode & 0xFFFFFFFF
print(f"exit code: 0x{code:08X}")
if code == 0xC0000139:
    print("=> STATUS_ENTRYPOINT_NOT_FOUND")
elif code == 0xC0000135:
    print("=> STATUS_DLL_NOT_FOUND")
out = (proc.stdout or "") + (proc.stderr or "")
print(out[:1500])
