# Export file format

Files use the extension `.hoard`. All integers are little-endian. A file is a
header, any number of entries, and an end marker.

```
header   "HOARDLNG" (8 bytes) | version u16 | reserved u16 (zero)
entry    tag u8 = 1 | body | checksum [32]
end      tag u8 = 0 | entry count u64
```

The body of an entry:

```
used_at   i64, unix milliseconds
flags     u8: 1 keep, 2 has source app, 4 has title; other bits must be zero
source    string, only if flag 2 is set
title     string, only if flag 4 is set
levels    u8, number of group levels (at most 64)
group     levels x string, outermost first
formats   u16, number of formats (at most 256)
format    formats x ( name: string | length: u64 | data: length bytes )
```

A string is a `u32` byte length (at most 65536) followed by UTF-8 bytes.
Format data is at most 1 GiB per format.

The checksum is the blake3 hash of the body. It detects damage, not
tampering. The end marker's count must equal the number of entries read.

## Reading

Lengths are compared with the limits before any bytes are read, and buffers
grow only as data arrives, so a false length cannot force a large allocation.
After the first error the reader stops. Entries it already returned are
valid, so a cut-off file still yields its intact part. A file without an end
marker is reported as cut off even if its last entry is complete. Bytes after
the end marker are ignored.

The first version is 1, so a file that says version 0 is not an export file.
A reader refuses a version higher than it knows. New versions may add fields
only by raising the version number. For the same reason the reserved field is
written as zero and not looked at.
