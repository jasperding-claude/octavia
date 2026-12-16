# octavia.driver.modbus

Set channel parameters to `{"mode":"tcp","host":"127.0.0.1","port":502,"timeoutMs":3000}` or `{"mode":"rtu","port":"/dev/ttyUSB0","baud":9600,"parity":"none","dataBits":8,"stopBits":1,"interFrameMs":4,"timeoutMs":3000}`.
Each device accepts `unitId`, `wordOrder` (big or little) and `maxGap` (default 8). Enable writes with the device field `write`.

Use five or six digits starting with 0, 1, 3 or 4. The remaining digits are one-based. Coils and discrete inputs use bool. Registers accept int16, uint16, int32, uint32, float32, int64, uint64, float64 or string. A bool register bit such as `40001.3` is read-only. String points require a numeric `length` in registers and use NUL-padded UTF-8. Word order applies to the entire field. Values above the signed 64-bit range use decimal strings to preserve precision.

Write one coil with a boolean or consecutive coils with a string containing a JSON boolean array such as `[true,false,true]`. The array starts at the addressed coil. Health returns cumulative request counts by device for the current sessions.
