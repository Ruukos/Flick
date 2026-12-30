@echo off
rem Removes all registry entries created by Flick, including saved settings.
start "" "%~dp0flick.exe" --unregister
