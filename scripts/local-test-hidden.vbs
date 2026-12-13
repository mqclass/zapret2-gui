Option Explicit
Dim shell, folder, command
Set shell = CreateObject("WScript.Shell")
folder = CreateObject("Scripting.FileSystemObject").GetParentFolderName(WScript.ScriptFullName)
command = """" & shell.ExpandEnvironmentStrings("%SystemRoot%") & "\System32\WindowsPowerShell\v1.0\powershell.exe"" -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File """ & folder & "\local-test.ps1"""
If WScript.Arguments.Named.Exists("quick") Then command = command & " -Quick"
WScript.Quit shell.Run(command, 0, True)
