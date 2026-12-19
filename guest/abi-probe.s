// A freestanding iOS 5 ARMv7 guest. No iOS SDK libraries are required.
.text
.arm
.globl _start
_start:
    ldr     r0, [sp]
    cmp     r0, #1
    blo     fail

    // Cross from ARM into Thumb-2 and back through an actual Darwin syscall.
    blx     _getpid
    bcs     fail
    cmp     r0, #0
    beq     fail

    mvn     r12, #28               // mach_host_self: -29
    svc     #0x80
    cmp     r0, #0
    beq     fail
    mov     r8, r0

    mvn     r12, #25               // mach_reply_port: -26
    svc     #0x80
    cmp     r0, #0
    beq     fail
    mov     r4, r0

    adr     r0, request
    sub     sp, sp, #128
    mov     r1, sp
    ldmia   r0, {r5-r7, r9-r11}
    mov     r7, r8                 // msgh_remote_port
    mov     r9, r4                 // msgh_local_port
    stmia   r1!, {r5-r7, r9-r11}
    add     r0, r0, #24
    ldmia   r0, {r5-r7, r9}
    stmia   r1, {r5-r7, r9}

    mov     r0, sp                 // guest pointer to the message
    mov     r1, #3                 // MACH_SEND_MSG | MACH_RCV_MSG
    mov     r2, #40                // send size
    mov     r3, #128               // receive capacity
    mov     r5, #0                 // timeout
    mov     r6, #0                 // notify port
    mvn     r12, #30               // mach_msg: -31
    svc     #0x80
    cmp     r0, #0
    bne     fail
    ldr     r0, [sp, #20]
    cmp     r0, #300               // reply ID = 200 + 100
    bne     fail
    ldr     r0, [sp, #32]
    cmp     r0, #0                 // MIG RetCode
    bne     fail
    ldr     r0, [sp, #36]
    cmp     r0, #12                // HOST_BASIC_INFO_COUNT
    bne     fail
    ldr     r0, [sp, #52]
    cmp     r0, #12                // CPU_TYPE_ARM
    bne     fail
    ldr     r0, [sp, #56]
    cmp     r0, #9                 // CPU_SUBTYPE_ARM_V7
    bne     fail
    add     sp, sp, #128

    mov     r0, #1
    adr     r1, success
    adr     r2, success_end
    sub     r2, r2, r1
    mov     r12, #4                // write
    svc     #0x80
    bcs     fail
    cmp     r0, r2
    bne     fail
    mov     r0, #0
    b       finish

fail:
    mov     r0, #1
finish:
    mov     r12, #1                // exit
    svc     #0x80
    udf     #0

.p2align 2
request:
    .long   0x1513, 40, 0, 0, 0, 200
    .byte   0, 0, 0, 0, 1, 0, 0, 0 // NDR, little-endian integers
    .long   1, 12                   // HOST_BASIC_INFO, output capacity
success:
    .ascii  "PASS: ARM/Thumb, Darwin BSD traps, Mach host_info RPC\n"
success_end:

.p2align 1
.thumb
.thumb_func _getpid
_getpid:
    mov.w   r12, #20               // getpid, without altering flags
    svc     #0x80
    bx      lr
