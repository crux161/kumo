#J968_r34_005
"""A disposable FAT32 volume for --fs, containing the program at /SMOKE.ELF."""
import struct


def make_image(program):
    sector = 512
    file_clusters = (len(program) + sector - 1) // sector
    clusters = max(65525, file_clusters + 2049)
    fat_sectors = ((clusters + 2) * 4 + sector - 1) // sector
    data_sector = 32 + 2 * fat_sectors
    image = bytearray((data_sector + clusters) * sector)
    image[:11] = b"\xeb\x58\x90NIMBUS  "
    struct.pack_into("<HBHBHHBHHHII", image, 11, sector, 1, 32, 2, 0, 0, 0xf8,
                     0, 32, 64, 0, data_sector + clusters)
    struct.pack_into("<IHHIHH", image, 36, fat_sectors, 0, 0, 2, 1, 6)
    image[64] = 0x80
    image[66] = 0x29
    image[71:90] = b"NIMBUS     FAT32   "
    image[510:512] = b"\x55\xaa"
    struct.pack_into("<I", image, sector, 0x41615252)
    struct.pack_into("<IIII", image, sector + 484, 0x61417272,
                     clusters - file_clusters - 1, file_clusters + 3, 0)
    struct.pack_into("<I", image, sector + 508, 0xaa550000)
    image[6 * sector:7 * sector] = image[:sector]
    image[7 * sector:8 * sector] = image[sector:2 * sector]
    fat = bytearray(fat_sectors * sector)
    struct.pack_into("<III", fat, 0, 0x0ffffff8, 0x0fffffff, 0x0fffffff)
    for index in range(file_clusters):
        cluster = index + 3
        struct.pack_into("<I", fat, cluster * 4,
                         cluster + 1 if index + 1 < file_clusters else 0x0fffffff)
    image[32 * sector:(32 + fat_sectors) * sector] = fat
    image[(32 + fat_sectors) * sector:data_sector * sector] = fat
    root = data_sector * sector
    image[root:root + 11] = b"SMOKE   ELF"
    image[root + 11] = 0x20
    struct.pack_into("<HI", image, root + 26, 3, len(program))
    image[root + sector:root + sector + len(program)] = program
    return bytes(image)
