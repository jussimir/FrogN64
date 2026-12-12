# SPDX-License-Identifier: GPL-2.0-or-later
# Standalone big-endian guest for the post-IPL2 handoff. No SDK or firmware.
# Assemble for the N64 CPU, never link this into the PSP executable.
.set mips3
.set noreorder
.set noat
.text
.word 0x80371240,0,0x80000400,0
.org 0x20
.ascii "FrogN64 diagnostics "
.org 0x3e
.byte 0x45,0
.org 0x40
# IPL3: copy the payload with PI, then run it from RDRAM.
lui   $t0,0xa460
ori   $t1,$zero,0x400
sw    $t1,0($t0)
lui   $t2,0x1000
ori   $t2,$t2,0x1000
sw    $t2,4($t0)
ori   $t3,$zero,2559
sw    $t3,12($t0)
1: lw $t3,16($t0)
andi  $t3,$t3,3
bnez  $t3,1b
nop
lui   $t2,0x8000
ori   $t2,$t2,0x400
jr    $t2
ori   $s7,$zero,0xf064

.org 0x1000
# Test 3.0f and 9.0 as exact IEEE-754 bit patterns.
lui   $t0,0x3fc0
mtc1  $t0,$f0
nop
add.s $f2,$f0,$f0
cvt.d.s $f4,$f2
mul.d $f6,$f4,$f4
mfc1  $s0,$f2
dmfc1 $s1,$f6
# Send both results through SP DMEM and recover them at a different address.
lui   $t1,0xa009
swc1  $f2,0($t1)
sdc1  $f6,8($t1)
lw    $t3,8($t1)
sw    $t3,4($t1)
lui   $t0,0xa404
ori   $t2,$zero,0x100
lui   $t3,9
ori   $t4,$zero,7
sw    $t2,0($t0)
sw    $t3,4($t0)
sw    $t4,8($t0)
2: lw $t5,24($t0)
bnez  $t5,2b
nop
ori   $t3,$t3,0x100
sw    $t2,0($t0)
sw    $t3,4($t0)
sw    $t4,12($t0)
3: lw $t5,24($t0)
bnez  $t5,3b
nop
ld    $s2,0x100($t1)
# Touch the last installed RDRAM word, including the upper half in 8 MiB.
lui   $t0,0x8000
lw    $s3,0x318($t0)
addu  $t0,$t0,$s3
sw    $s7,-4($t0)
lw    $s5,-4($t0)
# Read the DMA result again through virtual page zero (PFN 0x90).
mtc0  $zero,$0
mtc0  $zero,$5
mtc0  $zero,$10
ori   $t1,$zero,0x2407
mtc0  $t1,$2
ori   $t1,$zero,0x2447
mtc0  $t1,$3
nop
nop
nop
tlbwi
nop
nop
nop
ld    $s6,0x100($zero)
# Submit two synthetic libultra tasks over the normal SP DMA path. The
# descriptors contain identification data for HLE, no Nintendo microcode.
lui   $t0,0xa404
lui   $t1,0xa430
ori   $t2,$zero,0xfc0
ori   $t3,$zero,0x600
ori   $t4,$zero,63
ori   $t5,$zero,0x210d
sw    $t2,0($t0)
sw    $t3,4($t0)
sw    $t4,8($t0)
sw    $t5,16($t0)
lw    $t8,16($t0)
lw    $t9,8($t1)
andi  $t9,$t9,0x21
ori   $t3,$zero,0x640
sw    $t2,0($t0)
sw    $t3,4($t0)
sw    $t4,8($t0)
sw    $t5,16($t0)
lw    $k0,16($t0)
lw    $k1,8($t1)
andi  $k1,$k1,0x21
# Acknowledge both interrupts independently.
ori   $t2,$zero,8
sw    $t2,16($t0)
lw    $t6,8($t1)
andi  $t6,$t6,0x21
ori   $t2,$zero,0x800
sw    $t2,0($t1)
lw    $t7,8($t1)
andi  $t7,$t7,0x21
.org 0x1150
4: b 4b
nop
.org 0x1200
.word 2,0,0x700,8, 0x700,8,0x800,0x300
.word 0,0,0,0, 0xc00,40,0,0
.word 1,0,0x700,8, 0x700,8,0xb00,0x40
.word 0,0,0,0, 0xc80,48,0,0
.org 0x1400
.word 1
.org 0x1428
.word 0x1e24138c,0,0xf0000f00
.org 0x1700
.ascii "FrogN64 Fast3D diagnostic"
.org 0x1800
# Load sixteen signed samples, mix into a clear buffer at half volume, save.
.word 0x08000000,0x00400020
.word 0x04000000,0x00000d00
.word 0x02000040,0x00000020
.word 0x0c004000,0x00000040
.word 0x06000000,0x00000e00
.org 0x1880
# Fill a 4 x 3 RGBA5551 target with red, sync the DP and end the list.
.word 0xff100003,0x00000f00
.word 0xef300000,0x00000000
.word 0xf7000000,0xf801f801
.word 0xf600c008,0
.word 0xe9000000,0
.word 0xb8000000,0
.org 0x1900
.rept 8
.word 0x0400fc00
.endr
.org 0x1a00
