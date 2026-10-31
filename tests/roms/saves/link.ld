ENTRY(_start)
MEMORY {
    ROM (rx) : ORIGIN = 0x08000000, LENGTH = 32M
    IWRAM (rwx) : ORIGIN = 0x03000000, LENGTH = 31K
}
SECTIONS {
    .text : {
        KEEP(*(.text.start))
        *(.text*)
        *(.rodata*)
        KEEP(*(.saveid))
    } > ROM
    .data : { *(.data*) } > IWRAM AT > ROM
    .bss (NOLOAD) : {
        . = ALIGN(4);
        __bss_start = .;
        *(.bss*) *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    } > IWRAM
    /DISCARD/ : { *(.ARM.exidx*) *(.ARM.attributes) *(.comment) }
}
ASSERT(SIZEOF(.data) == 0, "initialized data isn't copied to IWRAM; use const or bss")
