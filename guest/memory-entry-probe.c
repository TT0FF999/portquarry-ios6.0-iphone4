// Exercise the original libSystem's ARMv7 MIG calls against the Rust runtime.
typedef unsigned int u32;
typedef unsigned long long u64;

extern u32 mach_task_self_;
extern int vm_allocate(u32 task, u32 *address, u32 size, int flags);
extern int vm_deallocate(u32 task, u32 address, u32 size);
extern int mach_make_memory_entry_64(u32 task, u64 *size, u64 offset, int permission,
                                     u32 *entry, u32 parent);
extern int vm_map(u32 task, u32 *address, u32 size, u32 mask, int flags, u32 entry,
                  u32 offset, int copy, int protection, int maximum_protection, int inheritance);
extern int mach_port_deallocate(u32 task, u32 port);
extern int vm_purgable_control(u32 task, u32 address, int operation, int *state);
extern int puts(const char *text);

enum { PAGE_SIZE = 4096, ANYWHERE = 1, READ = 1, READ_WRITE = 3, INHERIT_NONE = 2 };
enum { NAMED = 0x20000, PURGEABLE = 0x40000, EMPTY = 2 };

static int check_snapshot(u32 task) {
    u32 original = 0, shared = 0, copy = 0, entry = 0;
    if (vm_allocate(task, &original, 2 * PAGE_SIZE, ANYWHERE)) return 1;
    const u32 value_offset = 52;
    const u32 exported = original + PAGE_SIZE + value_offset;
    *(volatile u32 *)exported = 0x28651912;
    u64 size = 64;
    if (mach_make_memory_entry_64(task, &size, exported, READ, &entry, 0)
        || entry == 0 || size != PAGE_SIZE) return 2;
    if (vm_deallocate(task, original, 2 * PAGE_SIZE)) return 3;
    if (vm_map(task, &shared, PAGE_SIZE, 0, ANYWHERE, entry, 0, 0,
               READ_WRITE, READ_WRITE, INHERIT_NONE)) return 4;
    if (vm_map(task, &copy, PAGE_SIZE, 0, ANYWHERE, entry, 0, 1,
               READ, READ, INHERIT_NONE)) return 5;
    if (mach_port_deallocate(task, entry)) return 6;
    if (*(volatile u32 *)(shared + value_offset) != 0x28651912
        || *(volatile u32 *)(copy + value_offset) != 0x28651912) return 7;
    *(volatile u32 *)(shared + value_offset) = 42;
    if (*(volatile u32 *)(copy + value_offset) != 0x28651912) return 8;
    if (vm_deallocate(task, shared, PAGE_SIZE) || vm_deallocate(task, copy, PAGE_SIZE)) return 9;
    puts("PASS: original ARMv7 libSystem created, mapped, copied, and released a memory entry");
    return 0;
}

static int check_purgeable_entry(u32 task) {
    u32 shared = 0, second = 0, entry = 0;
    u64 size = 2 * PAGE_SIZE;
    if (mach_make_memory_entry_64(task, &size, 0, NAMED | PURGEABLE | READ_WRITE, &entry, 0)
        || entry == 0 || size != 2 * PAGE_SIZE) return 10;
    if (vm_map(task, &shared, 2 * PAGE_SIZE, 0, ANYWHERE, entry, 0, 0,
               READ_WRITE, READ_WRITE, INHERIT_NONE)) return 11;
    if (vm_map(task, &second, PAGE_SIZE, 0, ANYWHERE, entry, PAGE_SIZE, 0,
               READ_WRITE, READ_WRITE, INHERIT_NONE)) return 12;
    *(volatile u32 *)(shared + PAGE_SIZE) = 42;
    if (*(volatile u32 *)second != 42 || mach_port_deallocate(task, entry)) return 13;
    int state = EMPTY;
    if (vm_purgable_control(task, shared, 0, &state) || state != 0) return 14;
    if (vm_purgable_control(task, second, 1, &state) || state != EMPTY
        || *(volatile u32 *)second != 0) return 15;
    puts("PASS: a purgeable memory entry retained state across aliases after releasing its port");
    return 0;
}

int main(void) {
    int result = check_snapshot(mach_task_self_);
    return result ? result : check_purgeable_entry(mach_task_self_);
}
