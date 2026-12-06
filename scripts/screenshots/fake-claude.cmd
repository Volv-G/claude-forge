@echo off
rem Stand-in for the Claude Code CLI used by scripts/screenshots.ps1 (no API calls).
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0fake-claude.ps1" %*
