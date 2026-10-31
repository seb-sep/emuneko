ENTRY(_start)
SECTIONS {
  . = 0x08000000;
  .text : { *(.text*) *(.rodata*) }
  . = 0x02000000;
  .bss (NOLOAD) : { *(.bss*) }
}
