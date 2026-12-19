// BuzzBee: tap to keep a bee in the air and fly it through the gaps between honeycomb pillars.
//
// An original game for the iOS 6 that PortQuarry runs, built without an Apple SDK (see README.md).
// Everything is drawn with OpenGL ES 1.1 from one texture atlas that art.rs generates.
#import "ios6.h"

typedef struct { float x, y, w, h; } Region;
#import "atlas.h"

extern char *getenv(const char *name);
extern void NSLog(NSString *format, ...);

#define VIEW_W 320.0f
#define VIEW_H 480.0f
#define GROUND_TOP 404.0f
#define PILLAR_W 52.0f
#define CAP_H 12.0f
#define GAP 112.0f
#define SPACING 172.0f
#define SPEED 112.0f
#define GRAVITY 1250.0f
#define FLAP_SPEED (-330.0f)
#define MAX_FALL 460.0f
#define BEE_X 88.0f
#define BEE_RADIUS 11.0f
#define PILLARS 3
#define GL_NEAREST 0x2600

enum { READY, PLAYING, FALLING, OVER };

typedef struct { float x, gap; BOOL passed; } Pillar;
typedef struct { float x, y, u, v; unsigned int color; } Vertex;

#define MAX_VERTICES 6000
static Vertex vertices[MAX_VERTICES];
static int vertexCount;
static float shakeX, shakeY;

static unsigned int rgba(int r, int g, int b, int a) {
    return (unsigned int)r | (unsigned int)g << 8 | (unsigned int)b << 16 | (unsigned int)a << 24;
}

static void vertex(float x, float y, float u, float v, unsigned int color) {
    if (vertexCount >= MAX_VERTICES) return;
    Vertex *out = &vertices[vertexCount++];
    out->x = x + shakeX;
    out->y = y + shakeY;
    out->u = u / ATLAS_SIZE;
    out->v = v / ATLAS_SIZE;
    out->color = color;
}

// A quad with corners (x0, y0)-(x1, y1) showing the atlas rectangle (u0, v0)-(u1, v1).
static void quadUV(float x0, float y0, float x1, float y1, float u0, float v0, float u1, float v1,
                   unsigned int top, unsigned int bottom) {
    vertex(x0, y0, u0, v0, top);
    vertex(x1, y0, u1, v0, top);
    vertex(x0, y1, u0, v1, bottom);
    vertex(x1, y0, u1, v0, top);
    vertex(x1, y1, u1, v1, bottom);
    vertex(x0, y1, u0, v1, bottom);
}

static void sprite(Region r, float x, float y, float w, float h, unsigned int color) {
    quadUV(x, y, x + w, y + h, r.x, r.y, r.x + r.w, r.y + r.h, color, color);
}

static void rect(float x, float y, float w, float h, unsigned int color) {
    quadUV(x, y, x + w, y + h, 1.5f, 1.5f, 1.5f, 1.5f, color, color);
}

static void gradient(float x, float y, float w, float h, unsigned int top, unsigned int bottom) {
    quadUV(x, y, x + w, y + h, 1.5f, 1.5f, 1.5f, 1.5f, top, bottom);
}

// A sprite turned by `angle` around (cx, cy); (ox, oy) moves its centre before turning.
static void turned(Region r, float cx, float cy, float ox, float oy, float angle, unsigned int color) {
    float c = cosf(angle), s = sinf(angle);
    float hw = r.w / 2, hh = r.h / 2;
    float corners[4][2] = {{-hw, -hh}, {hw, -hh}, {-hw, hh}, {hw, hh}};
    float px[4], py[4];
    for (int i = 0; i < 4; i++) {
        float x = corners[i][0] + ox, y = corners[i][1] + oy;
        px[i] = cx + x * c - y * s;
        py[i] = cy + x * s + y * c;
    }
    vertex(px[0], py[0], r.x, r.y, color);
    vertex(px[1], py[1], r.x + r.w, r.y, color);
    vertex(px[2], py[2], r.x, r.y + r.h, color);
    vertex(px[1], py[1], r.x + r.w, r.y, color);
    vertex(px[3], py[3], r.x + r.w, r.y + r.h, color);
    vertex(px[2], py[2], r.x, r.y + r.h, color);
}

// Covers a rectangle with a repeating tile whose corner sits at (anchorX, anchorY).
static void tiled(Region t, float x, float y, float w, float h, float anchorX, float anchorY, unsigned int color) {
    float startX = anchorX - t.w * ceilf((anchorX - x) / t.w);
    float startY = anchorY - t.h * ceilf((anchorY - y) / t.h);
    for (float ty = startY; ty < y + h; ty += t.h) {
        for (float tx = startX; tx < x + w; tx += t.w) {
            float x0 = fmaxf(tx, x), y0 = fmaxf(ty, y);
            float x1 = fminf(tx + t.w, x + w), y1 = fminf(ty + t.h, y + h);
            if (x1 <= x0 || y1 <= y0) continue;
            quadUV(x0, y0, x1, y1, t.x + (x0 - tx), t.y + (y0 - ty), t.x + (x1 - tx), t.y + (y1 - ty), color, color);
        }
    }
}

static float textWidth(const char *text, float scale) {
    int count = 0;
    while (text[count]) count++;
    return count ? (count * 6 - 1) * scale : 0;
}

static void textAt(const char *text, float x, float y, float scale, unsigned int color) {
    for (int i = 0; text[i]; i++) {
        for (int g = 0; GLYPHS[g]; g++) {
            if (GLYPHS[g] == text[i]) {
                Region r = {g * 6, FONT_Y, 5, 7};
                sprite(r, x + i * 6 * scale, y, 5 * scale, 7 * scale, color);
                break;
            }
        }
    }
}

// Centred text with a dark outline.
static void label(const char *text, float centreX, float y, float scale, unsigned int color) {
    float x = floorf(centreX - textWidth(text, scale) / 2);
    float o = scale > 2 ? floorf(scale / 2) : 1;
    unsigned int dark = rgba(58, 40, 22, 255);
    for (int dx = -1; dx <= 1; dx++)
        for (int dy = -1; dy <= 1; dy++)
            if (dx || dy) textAt(text, x + dx * o, y + dy * o, scale, dark);
    textAt(text, x, y, scale, color);
}

// Centred text without an outline, for the light panel.
static void plainLabel(const char *text, float centreX, float y, float scale, unsigned int color) {
    textAt(text, floorf(centreX - textWidth(text, scale) / 2), y, scale, color);
}

static void number(int value, char *out) {
    char digits[12];
    int count = 0;
    do {
        digits[count++] = '0' + value % 10;
        value /= 10;
    } while (value && count < 11);
    for (int i = 0; i < count; i++) out[i] = digits[count - 1 - i];
    out[count] = 0;
}

static void joined(const char *prefix, int value, char *out) {
    int i = 0;
    while (prefix[i]) {
        out[i] = prefix[i];
        i++;
    }
    number(value, out + i);
}

@interface BuzzBeeView : UIView {
    EAGLContext *context;
    GLuint framebuffer, renderbuffer, atlas;
    GLint width, height;
    CFTimeInterval last;
    int state, score, best;
    BOOL newBest, autoplay;
    float time, stateTime, beeY, beeSpeed, beeAngle, wingTime, flash, shake;
    float groundOffset, hillOffset, cloudOffset;
    Pillar pillars[PILLARS];
}
@end

@implementation BuzzBeeView
+ (Class)layerClass {
    return [CAEAGLLayer class];
}

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    [[self layer] setOpaque:YES];
    context = [[EAGLContext alloc] initWithAPI:kEAGLRenderingAPIOpenGLES1];
    [EAGLContext setCurrentContext:context];
    glGenFramebuffersOES(1, &framebuffer);
    glBindFramebufferOES(GL_FRAMEBUFFER_OES, framebuffer);
    glGenRenderbuffersOES(1, &renderbuffer);
    glBindRenderbufferOES(GL_RENDERBUFFER_OES, renderbuffer);
    [context renderbufferStorage:GL_RENDERBUFFER_OES fromDrawable:[self layer]];
    glFramebufferRenderbufferOES(GL_FRAMEBUFFER_OES, GL_COLOR_ATTACHMENT0_OES, GL_RENDERBUFFER_OES, renderbuffer);
    glGetRenderbufferParameterivOES(GL_RENDERBUFFER_OES, GL_RENDERBUFFER_WIDTH_OES, &width);
    glGetRenderbufferParameterivOES(GL_RENDERBUFFER_OES, GL_RENDERBUFFER_HEIGHT_OES, &height);

    glGenTextures(1, &atlas);
    glBindTexture(GL_TEXTURE_2D, atlas);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, ATLAS_SIZE, ATLAS_SIZE, 0, GL_RGBA, GL_UNSIGNED_BYTE, atlas_pixels);

    best = [[NSUserDefaults standardUserDefaults] integerForKey:@"best"];
    const char *setting = getenv("BUZZBEE_AUTOPLAY");
    autoplay = setting != 0 && setting[0] == '1';
    if (autoplay) NSLog(@"BuzzBee: flying by itself");
    [self reset];

    CADisplayLink *link = [CADisplayLink displayLinkWithTarget:self selector:@selector(tick:)];
    [link addToRunLoop:[NSRunLoop mainRunLoop] forMode:NSRunLoopCommonModes];
    return self;
}

- (float)randomGap {
    return 130.0f + arc4random_uniform(165);
}

- (void)reset {
    state = READY;
    stateTime = 0;
    score = 0;
    newBest = NO;
    beeY = 220;
    beeSpeed = 0;
    beeAngle = 0;
    for (int i = 0; i < PILLARS; i++) {
        pillars[i].x = VIEW_W + 80 + i * SPACING;
        pillars[i].gap = [self randomGap];
        pillars[i].passed = NO;
    }
}

- (void)flap {
    if (state == READY) {
        state = PLAYING;
        stateTime = 0;
    }
    beeSpeed = FLAP_SPEED;
}

- (void)hit {
    state = FALLING;
    stateTime = 0;
    flash = 1;
    shake = 0.3f;
    if (beeSpeed < 0) beeSpeed = 0;
    if (score > best) {
        best = score;
        newBest = YES;
        [[NSUserDefaults standardUserDefaults] setInteger:best forKey:@"best"];
        [[NSUserDefaults standardUserDefaults] synchronize];
    }
    NSLog(@"BuzzBee: game over with %d", score);
}

- (void)touchesBegan:(NSSet *)touches withEvent:(UIEvent *)event {
    if (state == READY || state == PLAYING) {
        [self flap];
    } else if (state == OVER && stateTime > 0.6f) {
        [self reset];
    }
}

static BOOL touches(float cx, float cy, float r, float x0, float y0, float x1, float y1) {
    float nx = fmaxf(x0, fminf(cx, x1)), ny = fmaxf(y0, fminf(cy, y1));
    return (nx - cx) * (nx - cx) + (ny - cy) * (ny - cy) < r * r;
}

- (BOOL)collides {
    if (beeY + BEE_RADIUS >= GROUND_TOP) return YES;
    for (int i = 0; i < PILLARS; i++) {
        Pillar *p = &pillars[i];
        float top = p->gap - GAP / 2, bottom = p->gap + GAP / 2;
        if (touches(BEE_X, beeY, BEE_RADIUS, p->x, -200, p->x + PILLAR_W, top - CAP_H) ||
            touches(BEE_X, beeY, BEE_RADIUS, p->x - 4, top - CAP_H, p->x + PILLAR_W + 4, top) ||
            touches(BEE_X, beeY, BEE_RADIUS, p->x - 4, bottom, p->x + PILLAR_W + 4, bottom + CAP_H) ||
            touches(BEE_X, beeY, BEE_RADIUS, p->x, bottom + CAP_H, p->x + PILLAR_W, GROUND_TOP))
            return YES;
    }
    return NO;
}

// The pilot for unattended checks: keep the bee in the lower half of the next gap.
- (void)pilot {
    if (state == READY && stateTime > 1.0f) {
        [self flap];
        return;
    }
    if (state == OVER && stateTime > 2.0f) {
        [self reset];
        return;
    }
    if (state != PLAYING) return;
    float target = 250;
    float nearest = 1e9f;
    for (int i = 0; i < PILLARS; i++) {
        if (pillars[i].x + PILLAR_W > BEE_X - BEE_RADIUS && pillars[i].x < nearest) {
            nearest = pillars[i].x;
            target = pillars[i].gap + 22;
        }
    }
    if (beeY > target && beeSpeed > -40) [self flap];
}

- (void)update:(float)dt {
    time += dt;
    stateTime += dt;
    wingTime += dt;
    flash = fmaxf(0, flash - dt * 3);
    shake = fmaxf(0, shake - dt);
    if (autoplay) [self pilot];
    if (state == READY || state == PLAYING) {
        groundOffset = fmodf(groundOffset + SPEED * dt, 64);
        hillOffset = fmodf(hillOffset + SPEED * 0.25f * dt, 128);
        cloudOffset = fmodf(cloudOffset + SPEED * 0.1f * dt, VIEW_W + 64);
    }
    if (state == READY) {
        beeY = 220 + sinf(time * 5) * 6;
        beeAngle = 0;
        return;
    }
    if (state == OVER) return;
    beeSpeed = fminf(beeSpeed + GRAVITY * dt, MAX_FALL);
    beeY += beeSpeed * dt;
    if (beeY < -20) {
        beeY = -20;
        beeSpeed = 0;
    }
    float target = beeSpeed < 0 ? -0.35f : fminf(1.4f, beeSpeed / MAX_FALL * 1.6f);
    beeAngle += (target - beeAngle) * fminf(1, dt * (beeSpeed < 0 ? 14 : 5));
    if (state == FALLING) {
        if (beeY + BEE_RADIUS >= GROUND_TOP) {
            beeY = GROUND_TOP - BEE_RADIUS;
            state = OVER;
            stateTime = 0;
        }
        return;
    }
    for (int i = 0; i < PILLARS; i++) {
        Pillar *p = &pillars[i];
        p->x -= SPEED * dt;
        if (p->x < -PILLAR_W - 10) {
            p->x += PILLARS * SPACING;
            p->gap = [self randomGap];
            p->passed = NO;
        }
        if (!p->passed && p->x + PILLAR_W / 2 < BEE_X) {
            p->passed = YES;
            score++;
            NSLog(@"BuzzBee: score %d", score);
        }
    }
    if ([self collides]) [self hit];
}

- (void)drawPillar:(Pillar *)p {
    float top = p->gap - GAP / 2, bottom = p->gap + GAP / 2;
    unsigned int plain = rgba(255, 255, 255, 255);
    float spans[2][2] = {{-4, top - CAP_H}, {bottom + CAP_H, GROUND_TOP}};
    for (int i = 0; i < 2; i++) {
        float y0 = spans[i][0], y1 = spans[i][1];
        if (y1 <= y0) continue;
        tiled(R_PILLAR, p->x, y0, PILLAR_W, y1 - y0, p->x, i == 0 ? top : bottom, plain);
        rect(p->x + 3, y0, 5, y1 - y0, rgba(255, 255, 255, 70));
        rect(p->x + PILLAR_W - 10, y0, 8, y1 - y0, rgba(120, 60, 0, 70));
        rect(p->x, y0, 2, y1 - y0, rgba(58, 40, 22, 255));
        rect(p->x + PILLAR_W - 2, y0, 2, y1 - y0, rgba(58, 40, 22, 255));
    }
    sprite(R_CAP, p->x - 4, top - CAP_H, 60, CAP_H, plain);
    sprite(R_CAP, p->x - 4, bottom, 60, CAP_H, plain);
}

- (void)render {
    vertexCount = 0;
    float s = shake > 0 ? shake * 14 : 0;
    shakeX = s ? (float)((int)arc4random_uniform(7) - 3) * s / 3 : 0;
    shakeY = s ? (float)((int)arc4random_uniform(7) - 3) * s / 3 : 0;
    unsigned int plain = rgba(255, 255, 255, 255);

    gradient(-8, -8, VIEW_W + 16, GROUND_TOP + 8, rgba(112, 200, 240, 255), rgba(206, 238, 252, 255));
    static const float clouds[4][2] = {{20, 60}, {150, 110}, {250, 40}, {330, 150}};
    for (int i = 0; i < 4; i++) {
        float x = fmodf(clouds[i][0] - cloudOffset + VIEW_W + 64, VIEW_W + 64) - 56;
        sprite(R_CLOUD, x, clouds[i][1], 48, 22, plain);
    }
    tiled(R_HILLS, -8, GROUND_TOP - 52, VIEW_W + 16, 40, -hillOffset * 0.5f, GROUND_TOP - 52, rgba(215, 240, 215, 255));
    tiled(R_HILLS, -8, GROUND_TOP - 36, VIEW_W + 16, 40, -hillOffset, GROUND_TOP - 36, plain);
    for (int i = 0; i < PILLARS; i++) [self drawPillar:&pillars[i]];
    tiled(R_GRASS, -8, GROUND_TOP, VIEW_W + 16, 16, -groundOffset, GROUND_TOP, plain);
    tiled(R_SOIL, -8, GROUND_TOP + 16, VIEW_W + 16, VIEW_H - GROUND_TOP, -groundOffset, GROUND_TOP + 16, plain);
    for (float x = -groundOffset; x < VIEW_W + 8; x += 64) {
        sprite(R_FLOWER_PINK, x + 10, GROUND_TOP + 4, 7, 7, plain);
        sprite(R_FLOWER_WHITE, x + 42, GROUND_TOP + 6, 7, 7, plain);
    }

    float beat = state == PLAYING ? 0.04f : 0.09f;
    BOOL up = state == OVER || ((int)(wingTime / beat)) % 2 == 0;
    float drawY = floorf(beeY);
    turned(R_BEE, BEE_X, drawY, 0, 1, beeAngle, plain);
    if (up) turned(R_WING_UP, BEE_X, drawY, -3, -11, beeAngle, plain);
    else turned(R_WING_DOWN, BEE_X, drawY, -2, -6, beeAngle, plain);

    char text[32];
    unsigned int gold = rgba(255, 214, 64, 255), cream = rgba(255, 248, 230, 255);
    if (state == PLAYING || state == FALLING) {
        number(score, text);
        label(text, VIEW_W / 2, 36, 5, plain);
    } else if (state == READY) {
        label("BUZZBEE", VIEW_W / 2, 84, 6, gold);
        if (fmodf(time, 1.0f) < 0.7f) label("TAP TO FLY", VIEW_W / 2, 300, 3, plain);
        if (best > 0) {
            joined("BEST ", best, text);
            label(text, VIEW_W / 2, 340, 2, cream);
        }
    } else {
        label("GAME OVER", VIEW_W / 2, 96, 5, gold);
        rect(56, 164, 208, 124, rgba(58, 40, 22, 255));
        rect(59, 167, 202, 118, rgba(255, 244, 214, 255));
        rect(59, 167, 202, 6, rgba(255, 226, 130, 255));
        unsigned int brown = rgba(150, 90, 20, 255), dark = rgba(58, 40, 22, 255);
        plainLabel("SCORE", VIEW_W / 2, 186, 2, brown);
        number(score, text);
        plainLabel(text, VIEW_W / 2, 208, 4, dark);
        joined("BEST ", best, text);
        plainLabel(text, VIEW_W / 2, 254, 2, brown);
        if (newBest) plainLabel("NEW!", 226, 186, 2, rgba(230, 70, 110, 255));
        if (stateTime > 0.6f) label("TAP TO RETRY", VIEW_W / 2, 320, 2, plain);
    }
    if (flash > 0) rect(-8, -8, VIEW_W + 16, VIEW_H + 16, rgba(255, 255, 255, (int)(flash * 200)));

    glViewport(0, 0, width, height);
    glMatrixMode(GL_PROJECTION);
    glLoadIdentity();
    glOrthof(0, VIEW_W, VIEW_H, 0, -1, 1);
    glMatrixMode(GL_MODELVIEW);
    glLoadIdentity();
    glEnable(GL_TEXTURE_2D);
    glBindTexture(GL_TEXTURE_2D, atlas);
    glEnable(GL_BLEND);
    glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
    glEnableClientState(GL_VERTEX_ARRAY);
    glEnableClientState(GL_TEXTURE_COORD_ARRAY);
    glEnableClientState(GL_COLOR_ARRAY);
    glVertexPointer(2, GL_FLOAT, sizeof(Vertex), &vertices[0].x);
    glTexCoordPointer(2, GL_FLOAT, sizeof(Vertex), &vertices[0].u);
    glColorPointer(4, GL_UNSIGNED_BYTE, sizeof(Vertex), &vertices[0].color);
    glDrawArrays(GL_TRIANGLES, 0, vertexCount);
    [context presentRenderbuffer:GL_RENDERBUFFER_OES];
}

- (void)tick:(CADisplayLink *)link {
    CFTimeInterval now = [link timestamp];
    float dt = last > 0 ? (float)(now - last) : 1.0f / 60;
    last = now;
    if (dt > 0.05f) dt = 0.05f;
    if (dt < 0) dt = 0;
    // Small steps keep the physics the same at any frame rate.
    while (dt > 0) {
        float step = dt > 1.0f / 120 ? 1.0f / 120 : dt;
        [self update:step];
        dt -= step;
    }
    [self render];
}
@end

@interface BuzzBeeDelegate : UIResponder {
    UIWindow *window;
}
@end

@implementation BuzzBeeDelegate
- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)options {
    [application setStatusBarHidden:YES];
    [application setIdleTimerDisabled:YES];
    CGRect bounds = [[UIScreen mainScreen] bounds];
    window = [[UIWindow alloc] initWithFrame:bounds];
    UIViewController *controller = [[UIViewController alloc] init];
    [controller setView:[[[BuzzBeeView alloc] initWithFrame:bounds] autorelease]];
    [window setRootViewController:controller];
    [window makeKeyAndVisible];
    return YES;
}
@end

int main(int argc, char *argv[]) {
    return UIApplicationMain(argc, argv, nil, @"BuzzBeeDelegate");
}
