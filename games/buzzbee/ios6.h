// The few iOS 6 interfaces BuzzBee uses, declared by hand so that the game builds without an
// Apple SDK. Only names, argument types and the classes' places in the hierarchy are given; the
// code they stand for is in the firmware that PortQuarry runs.

typedef signed char BOOL;
#define YES ((BOOL)1)
#define NO ((BOOL)0)
#define nil ((id)0)
typedef float CGFloat;
typedef int NSInteger;
typedef unsigned int NSUInteger;
typedef double NSTimeInterval;
typedef double CFTimeInterval;
typedef struct { CGFloat x, y; } CGPoint;
typedef struct { CGFloat width, height; } CGSize;
typedef struct { CGPoint origin; CGSize size; } CGRect;
typedef struct objc_class *Class;
typedef struct objc_object { Class isa; } *id;
typedef struct objc_selector *SEL;

static inline CGRect CGRectMake(CGFloat x, CGFloat y, CGFloat w, CGFloat h) {
    CGRect r = {{x, y}, {w, h}};
    return r;
}

__attribute__((objc_root_class))
@interface NSObject {
    Class isa;
}
+ (id)alloc;
+ (Class)class;
- (id)init;
- (id)retain;
- (oneway void)release;
- (id)autorelease;
@end

@class NSString, NSSet, UIEvent, UIWindow, UIScreen, NSRunLoop, NSDictionary;

@interface NSString : NSObject
@end

@interface NSSet : NSObject
- (id)anyObject;
@end

@interface NSRunLoop : NSObject
+ (NSRunLoop *)mainRunLoop;
@end

@interface NSUserDefaults : NSObject
+ (NSUserDefaults *)standardUserDefaults;
- (NSInteger)integerForKey:(NSString *)key;
- (void)setInteger:(NSInteger)value forKey:(NSString *)key;
- (BOOL)synchronize;
@end

@interface NSFileManager : NSObject
+ (NSFileManager *)defaultManager;
- (BOOL)fileExistsAtPath:(NSString *)path;
@end

extern NSString *NSHomeDirectory(void);

@interface NSString (Paths)
- (NSString *)stringByAppendingPathComponent:(NSString *)component;
@end

extern NSString *const NSDefaultRunLoopMode;
extern NSString *const NSRunLoopCommonModes;

@interface UIResponder : NSObject
- (void)touchesBegan:(NSSet *)touches withEvent:(UIEvent *)event;
@end

@interface UIScreen : NSObject
+ (UIScreen *)mainScreen;
- (CGRect)bounds;
- (CGFloat)scale;
@end

@interface CALayer : NSObject
- (void)setOpaque:(BOOL)opaque;
@end

@interface CAEAGLLayer : CALayer
- (void)setDrawableProperties:(NSDictionary *)properties;
@end

@interface UIView : UIResponder
+ (Class)layerClass;
- (id)initWithFrame:(CGRect)frame;
- (CALayer *)layer;
- (void)addSubview:(UIView *)view;
- (void)setContentScaleFactor:(CGFloat)scale;
- (void)setMultipleTouchEnabled:(BOOL)enabled;
@end

@interface UIWindow : UIView
- (void)makeKeyAndVisible;
- (void)setRootViewController:(id)controller;
@end

@interface UIViewController : UIResponder
- (void)setView:(UIView *)view;
- (UIView *)view;
@end

@interface UIApplication : UIResponder
+ (UIApplication *)sharedApplication;
- (void)setStatusBarHidden:(BOOL)hidden;
- (void)setIdleTimerDisabled:(BOOL)disabled;
@end

@interface CADisplayLink : NSObject
+ (CADisplayLink *)displayLinkWithTarget:(id)target selector:(SEL)selector;
- (void)addToRunLoop:(NSRunLoop *)runLoop forMode:(NSString *)mode;
- (CFTimeInterval)timestamp;
- (void)setFrameInterval:(NSInteger)interval;
@end

@interface EAGLContext : NSObject
+ (BOOL)setCurrentContext:(EAGLContext *)context;
- (id)initWithAPI:(NSUInteger)api;
- (BOOL)renderbufferStorage:(NSUInteger)target fromDrawable:(id)drawable;
- (BOOL)presentRenderbuffer:(NSUInteger)target;
@end

#define kEAGLRenderingAPIOpenGLES1 1

extern int UIApplicationMain(int argc, char *argv[], NSString *principal, NSString *delegate);
extern unsigned int arc4random(void);
extern unsigned int arc4random_uniform(unsigned int bound);
extern void *calloc(unsigned long count, unsigned long size);
extern void free(void *pointer);
extern float sinf(float x);
extern float cosf(float x);
extern float floorf(float x);
extern float ceilf(float x);
extern float fmodf(float x, float y);
extern float fmaxf(float x, float y);
extern float fminf(float x, float y);

// OpenGL ES 1.1 with the framebuffer extension, as the firmware's OpenGLES framework exports it.
typedef unsigned int GLenum, GLuint, GLbitfield;
typedef int GLint, GLsizei;
typedef float GLfloat, GLclampf;
typedef unsigned char GLubyte;

#define GL_COLOR_BUFFER_BIT 0x4000
#define GL_TRIANGLES 0x0004
#define GL_TRIANGLE_STRIP 0x0005
#define GL_FLOAT 0x1406
#define GL_UNSIGNED_BYTE 0x1401
#define GL_PROJECTION 0x1701
#define GL_MODELVIEW 0x1700
#define GL_TEXTURE_2D 0x0DE1
#define GL_BLEND 0x0BE2
#define GL_SRC_ALPHA 0x0302
#define GL_ONE 1
#define GL_ONE_MINUS_SRC_ALPHA 0x0303
#define GL_VERTEX_ARRAY 0x8074
#define GL_COLOR_ARRAY 0x8076
#define GL_TEXTURE_COORD_ARRAY 0x8078
#define GL_RGBA 0x1908
#define GL_TEXTURE_MIN_FILTER 0x2801
#define GL_TEXTURE_MAG_FILTER 0x2800
#define GL_TEXTURE_WRAP_S 0x2802
#define GL_TEXTURE_WRAP_T 0x2803
#define GL_LINEAR 0x2601
#define GL_REPEAT 0x2901
#define GL_CLAMP_TO_EDGE 0x812F
#define GL_DEPTH_TEST 0x0B71
#define GL_FRAMEBUFFER_OES 0x8D40
#define GL_RENDERBUFFER_OES 0x8D41
#define GL_COLOR_ATTACHMENT0_OES 0x8CE0
#define GL_RENDERBUFFER_WIDTH_OES 0x8D42
#define GL_RENDERBUFFER_HEIGHT_OES 0x8D43
#define GL_FRAMEBUFFER_COMPLETE_OES 0x8CD5

extern void glClearColor(GLclampf r, GLclampf g, GLclampf b, GLclampf a);
extern void glClear(GLbitfield mask);
extern void glViewport(GLint x, GLint y, GLsizei w, GLsizei h);
extern void glMatrixMode(GLenum mode);
extern void glLoadIdentity(void);
extern void glOrthof(GLfloat l, GLfloat r, GLfloat b, GLfloat t, GLfloat n, GLfloat f);
extern void glEnable(GLenum cap);
extern void glDisable(GLenum cap);
extern void glBlendFunc(GLenum s, GLenum d);
extern void glEnableClientState(GLenum array);
extern void glDisableClientState(GLenum array);
extern void glVertexPointer(GLint size, GLenum type, GLsizei stride, const void *pointer);
extern void glColorPointer(GLint size, GLenum type, GLsizei stride, const void *pointer);
extern void glTexCoordPointer(GLint size, GLenum type, GLsizei stride, const void *pointer);
extern void glDrawArrays(GLenum mode, GLint first, GLsizei count);
extern void glGenTextures(GLsizei n, GLuint *textures);
extern void glBindTexture(GLenum target, GLuint texture);
extern void glTexParameteri(GLenum target, GLenum name, GLint value);
extern void glTexImage2D(GLenum target, GLint level, GLint internal, GLsizei w, GLsizei h, GLint border,
                         GLenum format, GLenum type, const void *pixels);
extern void glColor4f(GLfloat r, GLfloat g, GLfloat b, GLfloat a);
extern void glGenFramebuffersOES(GLsizei n, GLuint *framebuffers);
extern void glBindFramebufferOES(GLenum target, GLuint framebuffer);
extern void glGenRenderbuffersOES(GLsizei n, GLuint *renderbuffers);
extern void glBindRenderbufferOES(GLenum target, GLuint renderbuffer);
extern void glFramebufferRenderbufferOES(GLenum target, GLenum attachment, GLenum rbtarget, GLuint rb);
extern void glGetRenderbufferParameterivOES(GLenum target, GLenum name, GLint *value);
extern GLenum glCheckFramebufferStatusOES(GLenum target);
