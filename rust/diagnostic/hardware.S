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
ori   $t3,$zero,511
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
4: b 4b
nop
.org 0x1200
