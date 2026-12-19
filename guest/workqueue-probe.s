// Check that ARM work items execute and return before the submitting thread resumes.
.text
.arm
.globl _start
_start:
    ldr     r0, =thread_entry
    ldr     r1, =worker
    mov     r2, #4096
    mov     r3, #0
    mov     r4, #0
    mov     r5, #0
    mov     r6, #0
    movw    r12, #366             // bsdthread_register
    svc     #0x80
    bcs     fail

    mov     r0, #0x10             // WQOPS_QUEUE_NEWSPISUPP, before workq_open
    mov     r1, #0
    mov     r2, #0
    mov     r3, #0
    movw    r12, #368
    svc     #0x80
    bcs     fail

    movw    r12, #367             // workq_open
    svc     #0x80
    bcs     fail

    ldr     r8, =work_item
    mov     r9, #1
submit:
    mov     r0, #1                // WQOPS_QUEUE_ADD
    mov     r1, r8
    mov     r2, #0
    mov     r3, #0x10000          // high-priority queue, allow overcommit
    movw    r12, #368             // workq_kernreturn
    svc     #0x80
    bcs     fail
    ldr     r0, [r8]
    cmp     r0, r9
    bne     fail
    add     r9, r9, #1
    cmp     r9, #3
    bne     submit

    mov     r0, #0x20             // WQOPS_QUEUE_REQTHREADS
    mov     r1, #0
    mov     r2, #1
    ldr     r3, =0x10002          // low-priority queue, allow overcommit
    movw    r12, #368
    svc     #0x80
    bcs     fail
    ldr     r10, =new_worker_ran
    ldr     r0, [r10]
    cmp     r0, #1
    bne     fail

    // Create a zero-count semaphore through the same MIG interface libdispatch uses.
    sub     sp, sp, #64
    ldr     r0, =0x1513
    str     r0, [sp]
    mov     r0, #40
    str     r0, [sp, #4]
    mvn     r12, #27              // task_self
    svc     #0x80
    mov     r9, r0
    str     r0, [sp, #8]
    mvn     r12, #25              // mach_reply_port
    svc     #0x80
    mov     r10, r0
    str     r0, [sp, #12]
    mov     r0, #0
    str     r0, [sp, #16]
    str     r0, [sp, #24]
    str     r0, [sp, #32]
    str     r0, [sp, #36]
    mov     r0, #1
    str     r0, [sp, #28]
    movw    r0, #3418
    str     r0, [sp, #20]
    mov     r0, sp
    mov     r1, #3
    mov     r2, #40
    mov     r3, #64
    mov     r4, r10
    mov     r5, #0
    mvn     r12, #30              // mach_msg
    svc     #0x80
    cmp     r0, #0
    bne     fail
    ldr     r0, [sp, #20]
    movw    r1, #3518
    cmp     r0, r1
    bne     fail
    ldr     r11, [sp, #28]

    mov     r0, r11
    mov     r1, #0
    ldr     r2, =1000000           // A 1 ms wait with no runnable guest thread.
    mvn     r12, #37              // semaphore_timedwait
    svc     #0x80
    cmp     r0, #49               // KERN_OPERATION_TIMED_OUT
    bne     fail

    ldr     r0, =thread_routine
    mov     r1, r11
    mov     r2, #65536
    mov     r3, #0
    mov     r4, #0
    movw    r12, #360             // bsdthread_create
    svc     #0x80
    bcs     fail
    ldr     r8, =child_finished
    ldr     r0, [r8]
    cmp     r0, #0
    bne     fail
    mov     r0, r11
    mvn     r12, #32              // semaphore_signal, unblocks the new pthread
    svc     #0x80
    cmp     r0, #0
    bne     fail
    mvn     r12, #59              // swtch, let the pending pthread run
    svc     #0x80
    ldr     r0, [r8]
    cmp     r0, #1
    bne     fail

    ldr     r0, =0x80001513
    str     r0, [sp]
    mov     r0, #40
    str     r0, [sp, #4]
    str     r9, [sp, #8]
    str     r10, [sp, #12]
    mov     r0, #0
    str     r0, [sp, #16]
    str     r0, [sp, #32]
    movw    r0, #3419
    str     r0, [sp, #20]
    mov     r0, #1
    str     r0, [sp, #24]
    str     r11, [sp, #28]
    ldr     r0, =0x00110000       // MACH_MSG_TYPE_MOVE_SEND
    str     r0, [sp, #36]
    mov     r0, sp
    mov     r1, #3
    mov     r2, #40
    mov     r3, #64
    mov     r4, r10
    mov     r5, #0
    mvn     r12, #30
    svc     #0x80
    cmp     r0, #0
    bne     fail
    ldr     r0, [sp, #32]         // MIG return code
    cmp     r0, #0
    bne     fail
    add     sp, sp, #64

    mov     r0, #1
    adr     r1, success
    ldr     r2, =(success_end - success)
    mov     r12, #4
    svc     #0x80
    bcs     fail
    mov     r0, #0
    b       finish

worker:
    tst     r4, #0x40000          // WQ_FLAG_THREAD_NEWSPI
    bne     new_worker
    ldr     r5, [r3]
    cmp     r5, r4                // first dispatch = 0, reused worker = 1
    bne     fail
    add     r5, r5, #1
    str     r5, [r3]
    b       worker_return

new_worker:
    cmp     r3, #0
    bne     fail
    ldr     r5, =0x70002          // NEWSPI, REUSE, OVERCOMMIT, low priority
    cmp     r4, r5
    bne     fail
    ldr     r5, =new_worker_ran
    mov     r6, #1
    str     r6, [r5]

worker_return:
    mov     r0, #4                // WQOPS_THREAD_RETURN
    movw    r12, #368
    svc     #0x80
    udf     #0

thread_entry:
    mov     r8, r1
    mov     r0, r3
    blx     r2
    mov     r0, #0
    mov     r1, #0
    mov     r2, r8
    mov     r3, #0
    movw    r12, #361             // bsdthread_terminate
    svc     #0x80
    udf     #0

thread_routine:
    mvn     r12, #35              // semaphore_wait
    svc     #0x80
    cmp     r0, #0
    bne     fail
    ldr     r1, =child_finished
    mov     r0, #1
    str     r0, [r1]
    bx      lr

fail:
    mov     r0, #1
finish:
    mov     r12, #1
    svc     #0x80
    udf     #0

success:
    .ascii  "PASS: iOS work queues reused ARM workers with both SPIs; pthreads waited, timed out, and signaled\n"
success_end:

.data
.p2align 2
work_item:
    .long 0
new_worker_ran:
    .long 0
child_finished:
    .long 0
