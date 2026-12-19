// Verify that a real ARM caller's PCM advances on the host playback clock.
typedef unsigned u32;

extern void *alcOpenDevice(const char *);
extern int alcCloseDevice(void *);
extern void *alcCreateContext(void *, const int *);
extern int alcMakeContextCurrent(void *);
extern void alcDestroyContext(void *);
extern void *alcGetProcAddress(void *, const char *);
extern void alGenBuffers(int, u32 *);
extern void alGenSources(int, u32 *);
extern void alDeleteBuffers(int, const u32 *);
extern void alDeleteSources(int, const u32 *);
extern void alSourcei(u32, int, int);
extern void alSourcePlay(u32);
extern void alSourceStop(u32);
extern void alGetSourcei(u32, int, int *);
extern int alGetError(void);
extern void guest_write(int, const void *, unsigned);
extern void guest_exit(int) __attribute__((noreturn));

static short samples[18000];

static void pause_ms(unsigned milliseconds) {
    register unsigned r0 __asm__("r0") = 0;
    register unsigned r1 __asm__("r1") = 2;
    register unsigned r2 __asm__("r2") = milliseconds;
    register int r12 __asm__("r12") = -61;
    __asm__ volatile("svc #0x80" : "+r"(r0) : "r"(r1), "r"(r2), "r"(r12) : "cc", "memory");
}

int run_openal_probe(void) {
    void *device = alcOpenDevice(0);
    if (!device)
        return 1;
    void *context = alcCreateContext(device, 0);
    if (!context || !alcMakeContextCurrent(context))
        return 2;

    void (*upload)(u32, int, const void *, int, int) = alcGetProcAddress(device, "alBufferDataStatic");
    if (!upload)
        return 3;
    for (unsigned i = 0; i < sizeof samples / sizeof samples[0]; i++) {
        int step = i % 100;
        samples[i] = (step < 50 ? step : 100 - step) * 24 - 600;
    }
    u32 source = 0, buffer = 0;
    alGenSources(1, &source);
    alGenBuffers(1, &buffer);
    upload(buffer, 0x1101, samples, sizeof samples, 44100);
    alSourcei(source, 0x1009, buffer);    // AL_BUFFER
    alSourcePlay(source);

    int state = 0, earlier = 0, later = 0;
    pause_ms(75);
    alGetSourcei(source, 0x1010, &state);    // AL_SOURCE_STATE
    alGetSourcei(source, 0x1025, &earlier);  // AL_SAMPLE_OFFSET
    pause_ms(125);
    alGetSourcei(source, 0x1025, &later);
    if (!source || !buffer || alGetError())
        return 4;
    if (state != 0x1012)
        return 8;
    if (earlier < 0 || later <= earlier)
        return 9;
    alSourceStop(source);
    alDeleteSources(1, &source);
    alDeleteBuffers(1, &buffer);
    if (alGetError())
        return 5;
    if (!alcMakeContextCurrent(0))
        return 7;
    alcDestroyContext(context);
    if (!alcCloseDevice(device))
        return 6;
    static const char proof[] = "PASS: original iOS 6 OpenAL PCM advanced on the host playback clock\n";
    guest_write(1, proof, sizeof proof - 1);
    return 0;
}

void start(void) {
    guest_exit(run_openal_probe());
}
