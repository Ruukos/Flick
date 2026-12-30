@echo off
rem Removes all registry entries created by Flick, including saved settings, and the thumbnail cache.
start "" "%~dp0flick.exe" --unregister
