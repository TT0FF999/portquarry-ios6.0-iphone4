.text
.arm
.globl _guest_write, _guest_exit
_guest_write:
    mov r12, #4
    svc #0x80
    bx lr
_guest_exit:
    mov r12, #1
    svc #0x80
    udf #0
