// @ts-check
// What is on the keys of each keyboard layout. The server reads this same file, so page and server always agree: after the equals sign it is JSON.
//
// "keys" has what a key gives alone, with Shift and with AltGr. Each of these has the four rows of a keyboard from the left, in the order of the USB
// numbers in `keys.rs`; a space means that nothing is there, or not the same thing on Windows and Linux. The last key of the third row is the one
// beside Enter, and the first of the fourth row the one beside the left Shift.
// "dead" has the keys that wait for the next one: pairs of a letter and what both become. Such a sign is not a second time in "keys". `tools/check-layouts.py` checks all of it.

/** @type {Record<string, { name: string, keys: string[][], dead: Record<string, string> }>} */
export const LAYOUTS = {
  "us": {
    "name": "US",
    "keys": [
      ["`1234567890-=", "qwertyuiop[]", "asdfghjkl;'\\", " zxcvbnm,./"],
      ["~!@#$%^&*()_+", "QWERTYUIOP{}", "ASDFGHJKL:\"|", " ZXCVBNM<>?"],
      ["             ", "            ", "            ", "           "]
    ],
    "dead": {}
  },
  "gb": {
    "name": "UK",
    "keys": [
      ["`1234567890-=", "qwertyuiop[]", "asdfghjkl;'#", "\\zxcvbnm,./"],
      ["¬!\"£$%^&*()_+", "QWERTYUIOP{}", "ASDFGHJKL:@~", "|ZXCVBNM<>?"],
      ["    €        ", "            ", "            ", "           "]
    ],
    "dead": {}
  },
  "de": {
    "name": "German",
    "keys": [
      ["^1234567890ß´", "qwertzuiopü+", "asdfghjklöä#", "<yxcvbnm,.-"],
      ["°!\"§$%&/()=?`", "QWERTZUIOPÜ*", "ASDFGHJKLÖÄ'", ">YXCVBNM;:_"],
      ["  ²³   {[]}\\ ", "@ €        ~", "            ", "|      µ   "]
    ],
    "dead": {
      "^": "aâeêiîoôuûAÂEÊIÎOÔUÛ",
      "´": "aáeéiíoóuúyýAÁEÉIÍOÓUÚYÝ",
      "`": "aàeèiìoòuùAÀEÈIÌOÒUÙ"
    }
  },
  "fr-windows": {
    "name": "French, on Windows",
    "keys": [
      ["²&é\"'(-è_çà)=", "azertyuiop^$", "qsdfghjklmù*", "<wxcvbn,;:!"],
      [" 1234567890°+", "AZERTYUIOP¨£", "QSDFGHJKLM%µ", ">WXCVBN?./§"],
      ["  ~#{[|`\\ @]}", "  €        ¤", "            ", "           "]
    ],
    "dead": {
      "^": "aâeêiîoôuûAÂEÊIÎOÔUÛ",
      "¨": "aäeëiïoöuüyÿAÄEËIÏOÖUÜ",
      "~": "aãnñoõAÃNÑOÕ",
      "`": "aàeèiìoòuùAÀEÈIÌOÒUÙ"
    }
  },
  "fr-linux": {
    "name": "French, on Linux",
    "keys": [
      ["²&é\"'(-è_çà)=", "azertyuiop^$", "qsdfghjklmù*", "<wxcvbn,;:!"],
      [" 1234567890°+", "AZERTYUIOP¨£", "QSDFGHJKLM%µ", ">WXCVBN?./§"],
      ["  ~#{[|`\\ @]}", "  €        ¤", "            ", "           "]
    ],
    "dead": {
      "^": "aâeêiîoôuûAÂEÊIÎOÔUÛ",
      "¨": "aäeëiïoöuüyÿAÄEËIÏOÖUÜ"
    }
  },
  "es-windows": {
    "name": "Spanish, on Windows",
    "keys": [
      ["º1234567890'¡", "qwertyuiop`+", "asdfghjklñ´ç", "<zxcvbnm,.-"],
      ["ª!\"·$%&/()=?¿", "QWERTYUIOP^*", "ASDFGHJKLÑ¨Ç", ">ZXCVBNM;:_"],
      ["\\|@#~ ¬      ", "  €       []", "          {}", "           "]
    ],
    "dead": {
      "^": "aâeêiîoôuûAÂEÊIÎOÔUÛ",
      "¨": "aäeëiïoöuüyÿAÄEËIÏOÖUÜ",
      "~": "aãnñoõAÃNÑOÕ",
      "´": "aáeéiíoóuúyýAÁEÉIÍOÓUÚYÝ",
      "`": "aàeèiìoòuùAÀEÈIÌOÒUÙ"
    }
  },
  "es-linux": {
    "name": "Spanish, on Linux",
    "keys": [
      ["º1234567890'¡", "qwertyuiop`+", "asdfghjklñ´ç", "<zxcvbnm,.-"],
      ["ª!\"·$%&/()=?¿", "QWERTYUIOP^*", "ASDFGHJKLÑ¨Ç", ">ZXCVBNM;:_"],
      ["\\|@#~ ¬      ", "  €       []", "          {}", "           "]
    ],
    "dead": {
      "^": "aâeêiîoôuûAÂEÊIÎOÔUÛ",
      "¨": "aäeëiïoöuüyÿAÄEËIÏOÖUÜ",
      "´": "aáeéiíoóuúyýAÁEÉIÍOÓUÚYÝ",
      "`": "aàeèiìoòuùAÀEÈIÌOÒUÙ"
    }
  },
  "be": {
    "name": "Belgian",
    "keys": [
      ["²&é\"'(§è!çà)-", "azertyuiop^$", "qsdfghjklmùµ", "<wxcvbn,;:="],
      ["³1234567890°_", "AZERTYUIOP¨*", "QSDFGHJKLM%£", ">WXCVBN?./+"],
      [" |@#     {}  ", "  €       []", "          ´`", "\\         ~"]
    ],
    "dead": {
      "^": "aâeêiîoôuûAÂEÊIÎOÔUÛ",
      "¨": "aäeëiïoöuüyÿAÄEËIÏOÖUÜ",
      "~": "aãnñoõAÃNÑOÕ",
      "´": "aáeéiíoóuúyýAÁEÉIÍOÓUÚYÝ",
      "`": "aàeèiìoòuùAÀEÈIÌOÒUÙ"
    }
  }
};
