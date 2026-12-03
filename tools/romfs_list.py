"""Lists the file paths in a RomFS image (as the runtime's --romfs takes it).

usage: python tools/romfs_list.py romfs.bin > files.txt
"""
import struct
import sys


def main():
    f = open(sys.argv[1], "rb")
    h = f.read(0x50)
    dir_meta, dir_meta_size = struct.unpack_from("<QQ", h, 0x18)
    file_meta, file_meta_size = struct.unpack_from("<QQ", h, 0x38)
    f.seek(dir_meta)
    dm = f.read(dir_meta_size)
    f.seek(file_meta)
    fm = f.read(file_meta_size)
    NONE = 0xFFFFFFFF
    out = sys.stdout

    def walk(off, path):
        _parent, sibling, child_dir, child_file, _hash, n = struct.unpack_from("<6I", dm, off)
        name = dm[off + 0x18: off + 0x18 + n].decode()
        here = f"{path}/{name}" if name else path
        fo = child_file
        while fo != NONE:
            _p, fsib, _o, _s, _h, fn = struct.unpack_from("<IIQQII", fm, fo)
            out.write(f"{here}/{fm[fo + 0x20: fo + 0x20 + fn].decode()}\n")
            fo = fsib
        d = child_dir
        while d != NONE:
            walk(d, here)
            d = struct.unpack_from("<I", dm, d + 4)[0]

    walk(0, "")


if __name__ == "__main__":
    main()
