# CAN drivers from others

bootCAN itself is under the MIT license in [LICENSE](LICENSE). The drivers below are not: each is
the work of its own maker, under that maker's license. bootCAN is not affiliated with UV Software,
MacCAN or PEAK-System.

## PCBUSB (macOS)

Copyright (C) 2013-2026 by UV Software, Berlin, Germany. All rights reserved.

The Mac app includes UV Software's "macOS Library for PCAN-USB Interfaces" (MacCAN), as the
complete, unmodified packages published at https://github.com/mac-can/PCBUSB-Library/releases:

| Package | Used on | SHA-256 |
|---|---|---|
| `macOS_Library_for_PCANUSB_v0.13.1.tar.gz` | macOS 15 and later | `96bf5c4e5546e664cbd3ff0d99aa4704f23b2267d6393017ca130920519d6af4` |
| `macOS_Library_for_PCANUSB_v0.13.tar.gz` | macOS 12 to 14 | `e06e5d650868b11ecb4c27f03749e61ab43825580c644ec593dd3e7ac7be0dd5` |

They are in [src-tauri/resources/drivers/macos](src-tauri/resources/drivers/macos). UV Software's
end-user license agreement is the file `PCBUSB/LICENSE` in each package, and is installed next to
the library. Installing the library means accepting it.

If you pass these packages on, keep them complete and unmodified, as that agreement requires.

## PCAN device driver and PCAN-Basic (Windows)

By PEAK-System Technik GmbH, under PEAK's own license. bootCAN does not include them; they come
from https://www.peak-system.com/.

PCAN is a registered trademark of PEAK-System Technik GmbH.
