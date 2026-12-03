// Module header shared by every module of the retail-style test program:
// a branch to the module's entry, then the offset of its MOD0 header, which
// points at the dynamic section and the .bss range (as in Nintendo modules).
.section .crt0, "ax"
.global __module_start
.global _start
__module_start:
_start:
    b       __module_entry
    .word   __nx_mod0 - __module_start

    .align  2
__nx_mod0:
    .ascii  "MOD0"
    .word   _DYNAMIC - __nx_mod0
    .word   __bss_start__ - __nx_mod0
    .word   __bss_end__ - __nx_mod0
    .word   0               // .eh_frame_hdr start
    .word   0               // .eh_frame_hdr end
    .word   0               // module object
