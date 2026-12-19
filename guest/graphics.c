// This program links against the CoreGraphics exports in the iOS 5 shared cache.
typedef struct { float x, y, width, height; } Rect;
extern void *CGColorSpaceCreateDeviceRGB(void);
extern void *CGBitmapContextCreate(void *, unsigned, unsigned, unsigned, unsigned, void *, unsigned);
extern void CGContextSetRGBFillColor(void *, float, float, float, float);
extern void CGContextFillRect(void *, Rect);
extern void CGContextFillEllipseInRect(void *, Rect);
extern void CGContextSetRGBStrokeColor(void *, float, float, float, float);
extern void CGContextSetLineWidth(void *, float);
extern void CGContextMoveToPoint(void *, float, float);
extern void CGContextAddCurveToPoint(void *, float, float, float, float, float, float);
extern void CGContextStrokePath(void *);
extern void guest_write(int, const void *, unsigned);
extern void guest_exit(int) __attribute__((noreturn));

enum { WIDTH = 320, HEIGHT = 192 };
static unsigned char rgba[WIDTH * HEIGHT * 4];
static unsigned char rgb[WIDTH * HEIGHT * 3];

static void fill(void *context, Rect rect, float r, float g, float b) {
    CGContextSetRGBFillColor(context, r, g, b, 1.0f);
    CGContextFillRect(context, rect);
}

static void draw(void *context) {
    fill(context, (Rect){0, 0, WIDTH, HEIGHT}, .05f, .10f, .15f);
    fill(context, (Rect){24, 24, 272, 144}, .09f, .16f, .23f);
    for (unsigned y = 40; y < 168; y += 16)
        fill(context, (Rect){24, y, 272, 1}, .13f, .22f, .31f);

    CGContextSetRGBStrokeColor(context, .93f, .77f, .47f, 1.0f);
    CGContextSetLineWidth(context, 4);
    CGContextMoveToPoint(context, 88, 62);
    CGContextAddCurveToPoint(context, 150, 62, 170, 130, 232, 130);
    CGContextStrokePath(context);

    CGContextSetRGBFillColor(context, .22f, .70f, .72f, 1.0f);
    CGContextFillEllipseInRect(context, (Rect){65, 39, 46, 46});
    CGContextSetRGBFillColor(context, .89f, .47f, .29f, 1.0f);
    CGContextFillEllipseInRect(context, (Rect){209, 107, 46, 46});
}

void start(void) {
    void *space = CGColorSpaceCreateDeviceRGB();
    void *context = CGBitmapContextCreate(rgba, WIDTH, HEIGHT, 8, WIDTH * 4, space, 1);
    if (!context)
        guest_exit(1);
    draw(context);

    for (unsigned i = 0; i < WIDTH * HEIGHT; ++i) {
        rgb[i * 3] = rgba[i * 4];
        rgb[i * 3 + 1] = rgba[i * 4 + 1];
        rgb[i * 3 + 2] = rgba[i * 4 + 2];
    }
    static const char header[] = "P6\n320 192\n255\n";
    guest_write(1, header, sizeof header - 1);
    guest_write(1, rgb, sizeof rgb);
    guest_exit(0);
}
