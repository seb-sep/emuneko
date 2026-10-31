@ flashcount: tiny GBA homebrew that keeps a boot counter in Flash.
@ Build-time symbol BANKS=1 (Flash 64K) or BANKS=2 (Flash 128K, also uses bank 1).
@ Each boot: read counters, erase sector 0 (per bank), program counter+1, then draw
@ counter bars: bank0 = green bars (top half), bank1 = yellow bars (bottom half).
@ Red full screen = flash write verify failed.
    .arm
    .section .text
    .global _start
_start:
    b main
    .space 0xBC                 @ header (logo, title, checksum) patched by mkrom.py
main:
    ldr r0, =0x04000000
    ldr r1, =0x0403             @ mode 3, BG2 on
    strh r1, [r0]
    ldr r8, =0x0E005555
    ldr r9, =0x0E002AAA
    ldr r10, =0x0E000000

    @ --- Flash ID (like real games' flash libraries: first access is a command write)
    mov r0, #0xAA ; strb r0, [r8]
    mov r0, #0x55 ; strb r0, [r9]
    mov r0, #0x90 ; strb r0, [r8]
    ldrb r11, [r10]             @ manufacturer
    ldrb r12, [r10, #1]         @ device
    mov r0, #0xAA ; strb r0, [r8]
    mov r0, #0x55 ; strb r0, [r9]
    mov r0, #0xF0 ; strb r0, [r8]

    mov r7, #0                  @ bank index
    ldr r6, =counts
bankloop:
.if BANKS == 2
    @ switch bank: AA 55 B0 @5555, then bank -> 0x0E000000
    mov r0, #0xAA ; strb r0, [r8]
    mov r0, #0x55 ; strb r0, [r9]
    mov r0, #0xB0 ; strb r0, [r8]
    strb r7, [r10]
.endif
    ldrb r4, [r10]              @ stored counter (0xFF = blank)
    cmp r4, #0xFF
    moveq r4, #0
    strb r4, [r6, r7]           @ remember for drawing (IWRAM via literal? no: use EWRAM)
    add r5, r4, #1
    @ sector erase sector 0: AA 55 80 AA 55 @5555/2AAA, 30 -> sector base
    mov r0, #0xAA ; strb r0, [r8]
    mov r0, #0x55 ; strb r0, [r9]
    mov r0, #0x80 ; strb r0, [r8]
    mov r0, #0xAA ; strb r0, [r8]
    mov r0, #0x55 ; strb r0, [r9]
    mov r0, #0x30 ; strb r0, [r10]
1:  ldrb r0, [r10]
    cmp r0, #0xFF
    bne 1b
    @ program byte: AA 55 A0 @5555, value -> addr
    mov r0, #0xAA ; strb r0, [r8]
    mov r0, #0x55 ; strb r0, [r9]
    mov r0, #0xA0 ; strb r0, [r8]
    and r5, r5, #0xFF
    strb r5, [r10]
    ldr r3, =0x100000
2:  subs r3, r3, #1
    beq fail
    ldrb r0, [r10]
    cmp r0, r5
    bne 2b
    add r7, r7, #1
    cmp r7, #BANKS
    blt bankloop

    @ --- draw: background blue, bars per bank
    ldr r0, =0x06000000
    ldr r1, =0x5000             @ BGR555 dark blue
    orr r1, r1, r1, lsl #16
    ldr r2, =(240*160*2/4)
3:  str r1, [r0], #4
    subs r2, r2, #1
    bne 3b
    mov r7, #0
drawbank:
    ldrb r4, [r6, r7]           @ previous count (what we read back from the .sav)
    cmp r7, #0
    ldreq r1, =0x03E0           @ green
    ldrne r1, =0x03FF           @ yellow
    mov r2, #80
    mul r3, r7, r2              @ y0 = bank*80
    add r3, r3, #10
    mov r5, #0                  @ bar index
bar:
    cmp r5, r4
    bge nextbank
    cmp r5, #19
    bge nextbank
    @ bar x = 4 + 12*i, 8 px wide, 60 px tall, starting row r3
    mov r2, #12
    mul r0, r5, r2
    add r0, r0, #4              @ x
    mov r2, #0                  @ row
row:
    add r12, r3, r2             @ y
    mov r11, #240
    mul r11, r12, r11
    add r11, r11, r0
    ldr r12, =0x06000000
    add r11, r12, r11, lsl #1
    mov r12, #8
px: strh r1, [r11], #2
    subs r12, r12, #1
    bne px
    add r2, r2, #1
    cmp r2, #60
    blt row
    add r5, r5, #1
    b bar
nextbank:
    add r7, r7, #1
    cmp r7, #BANKS
    blt drawbank
idle:
    b idle
fail:
    ldr r0, =0x06000000
    ldr r1, =0x001F001F
    ldr r2, =(240*160*2/4)
4:  str r1, [r0], #4
    subs r2, r2, #1
    bne 4b
    b idle
    .ltorg
    .align 2
savetag:
.if BANKS == 2
    .ascii "FLASH1M_V103\0\0\0\0"
.else
    .ascii "FLASH512_V131\0\0\0"
.endif
    .section .bss
counts: .space 4
