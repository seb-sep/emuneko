@ Entry point for the save test ROMs. The cartridge header (0x04-0xBF) is
@ filled in by mkrom.py; execution starts at 0x08000000 with a branch over it.
    .arm
    .section .text.start, "ax"
    .global _start
_start:
    b reset
    .space 0xBC
reset:
    mov r0, #0x12           @ IRQ mode stack
    msr cpsr_c, r0
    ldr sp, =0x03007FA0
    mov r0, #0x1F           @ system mode stack
    msr cpsr_c, r0
    ldr sp, =0x03007F00
    ldr r0, =__bss_start    @ zero .bss (IWRAM)
    ldr r1, =__bss_end
    mov r2, #0
1:  cmp r0, r1
    strlo r2, [r0], #4
    blo 1b
    ldr r0, =main
    mov lr, pc
    bx r0
2:  b 2b
    .ltorg
