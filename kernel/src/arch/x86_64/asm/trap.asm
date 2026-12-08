.align 16
.global interrupt_handlers
interrupt_handlers:
.set i, 0
.rept 256
# Exceptions with error code.
.if i == 8 || (10 <= i && i <= 14) || i == 17 || i == 21 || i == 29 || i == 30
    .align 16
    push i
    jmp interrupt_enter
# Interrupts and exceptions without error code.
.else
    .align 16
    push 0 # Dummy value as error code.
    push i
    jmp interrupt_enter
.endif

# Increment the counter.
.set i, i + 1
.endr

.global interrupt_enter
.align 16
interrupt_enter:
    # Swap the kernel and user GS if we were in user mode
    cmp QWORD ptr [rsp + 8 * 3], 0x08
    je 1f
    swapgs

1:
    # Save scratch registers
    push r11
    push r10
    push r9
    push r8
    push rdi
    push rsi
    push rdx
    push rcx
    push rax

    # Save preserved registers
    push r15
    push r14
    push r13
    push r12
    push rbx
    push rbp
    
    # While the handler runs, the stack pointer of the scheduler is kept in
    # RBX (preserved by the call, and already saved in the frame) and cleared
    # in the per-CPU data: a trap nested in the handler sees zero, so it
    # resumes the handler instead of returning to the scheduler.
    mov rbx, gs:0x08
    mov qword ptr gs:0x08, 0

    # Pass the frame and the stack pointer of the scheduler to the handler.
    # The stack is already aligned on 16 bytes, as required by the System V
    # ABI before a `call`: the CPU aligns it before pushing the 5 registers of
    # the interrupt frame, and the error code, the vector and the 15 registers
    # above are pushed after them, so 22 registers (176 bytes) in total.
    mov rdi, rsp
    mov rsi, rbx
    call trap_handler

    # The trap handler returns `TrapExit::Resume` (0) when the interrupted code
    # must be resumed directly, even if it is a thread: this is the case when
    # the handler ran on an interrupt stack (IST), where the context of the
    # thread must not be saved, since the next trap using the same interrupt
    # stack would overwrite it.
    test al, al
    jz 2f

    # Otherwise (`TrapExit::Scheduler`), if the trap interrupted a thread,
    # save its context and return to the scheduler. Otherwise, resume the
    # interrupted code, with the stack pointer of the scheduler restored.
    test rbx, rbx
    jnz thread_trap
2:
    mov gs:0x08, rbx
    jmp trap_resume


# Resume execution of the code that was interrupted by the trap. This is called
# from the trap handler after it has finished processing the trap, or to resume
# the execution of a thread that was interrupted by a trap.
.global trap_resume
.align 16
trap_resume:
    # Restore preserved registers
    pop rbp
    pop rbx
    pop r12
    pop r13
    pop r14
    pop r15

    # Restore scratch registers
    pop rax
    pop rcx
    pop rdx
    pop rsi
    pop rdi
    pop r8
    pop r9
    pop r10
    pop r11

    # Restore user GS if we were in user mode
    cmp QWORD ptr [rsp + 8 * 3], 0x08
    je 1f
    swapgs

1:
    # Skip error code and interrupt number on the stack
    # and resume execution
    add rsp, 16
    iretq
