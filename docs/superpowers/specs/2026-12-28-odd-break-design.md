# Design: `odd break`

Date: 2026-12-28.
Status: approved.

## Intent

A person who writes a reader of files wants a file with one known fault.
`odd break` makes that file, and names the fault.

    odd break zip --fault bad-crc -o test.zip
    odd break --list
    odd break zip --list

## The faults

| Format | Fault | The one thing that is wrong |
| :-- | :-- | :-- |
| zip | `bad-crc` | The CRC-32 does not match the data. Both headers hold the same wrong value. |
| zip | `no-end-record` | The end-of-central-directory record is missing. |
| zip | `bad-offset` | The central directory points to the wrong place for the file header. |
| png | `bad-crc` | The CRC of the `IDAT` chunk is wrong. |
| png | `no-iend` | The `IEND` chunk is missing. |
| png | `short-data` | The image data has too few rows. Each checksum is correct. |
| json | `trailing-comma` | A comma comes before the last `}`. |
| json | `no-close` | The last `}` is missing. |
| json | `bad-utf8` | A string holds one byte that is not UTF-8. |

## Rules

- `odd` builds a small valid file in memory. A recipe changes one thing.
- A recipe is one function and one line of a table. It has its own test.
- The bytes have no clock time and no random data. A test pins the SHA-256 of
  each file.
- A file that exists stays. `odd` exits 1. The write itself refuses it too.
- `odd` does not make a missing folder.
- An unknown format or fault, and a missing `--fault` or `-o`, exit 2.
- `--undo` deletes the files that `odd break` made. It keeps a file that
  changed since.
- Undo of a file that is gone already is done, for each oddity.

## Approaches

| Approach | For | Against |
| :-- | :-- | :-- |
| **Bytes by hand (picked)** | No new dependency. The recipe controls each byte. | `odd` holds a small writer for ZIP and PNG. |
| The `zip` and `png` crates | Less code for the valid file | They write valid files only, so each fault still changes bytes by hand. A new version can change the bytes. |
| Break a file of the person | Real files | The fault is not exact, and the bytes depend on the file. |

## Steps

1. Undo accepts a file that is gone.
2. `Ctx` gets a write that refuses a file that exists.
3. The table, the command and the ZIP recipes.
4. The PNG recipes, then the JSON recipes.
