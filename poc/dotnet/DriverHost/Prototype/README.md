Files in this folder are copied unchanged from the prototype
https://github.com/jasperding-claude/twin-data-collector (IndustrialDataCollector/),
except `SimulatorDriver.cs`, which was only converted from GB18030 to UTF-8, and
`Utils/Logger.cs`, which is a headless shim replacing the WinForms logger.
They compile on .NET 10 as-is; the host loads them through `PrototypeDriverAdapter`.
