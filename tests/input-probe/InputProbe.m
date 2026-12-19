// InputProbe: an iOS 6 app that logs the input UIKit hands it, so checks can compare what the
// host sent with what an app sees. Each line starts with "probe:".
// Touches: "began|moved|ended|cancelled N of M", N touches in the call and M in the event.
// UIAccelerometer, asked for 30 readings a second: "acceleration X Y Z" in g.
// UIDevice: "orientation N" at launch and on each UIDeviceOrientationDidChangeNotification.
// CMMotionManager, read twice a second: "motion available A G" at launch, with 1 for an
// available accelerometer and gyroscope, then "motion acceleration X Y Z" in g and
// "motion rotation X Y Z" in radians a second once each has a reading.

typedef signed char BOOL;
#define YES ((BOOL)1)
#define nil ((id)0)
typedef float CGFloat;
typedef unsigned int NSUInteger;
typedef int NSInteger;
typedef double NSTimeInterval;
typedef struct { CGFloat x, y; } CGPoint;
typedef struct { CGFloat width, height; } CGSize;
typedef struct { CGPoint origin; CGSize size; } CGRect;
typedef struct objc_class *Class;
typedef struct objc_object { Class isa; } *id;
typedef struct objc_selector *SEL;

__attribute__((objc_root_class))
@interface NSObject {
    Class isa;
}
+ (id)alloc;
- (id)init;
- (id)autorelease;
@end

@class NSDictionary;
@interface NSString : NSObject
@end
@interface NSSet : NSObject
- (NSUInteger)count;
@end
@interface UIEvent : NSObject
- (NSSet *)allTouches;
@end
@interface UIColor : NSObject
+ (UIColor *)colorWithWhite:(CGFloat)white alpha:(CGFloat)alpha;
@end
@interface UIResponder : NSObject
@end
@interface UIView : UIResponder
- (id)initWithFrame:(CGRect)frame;
- (void)setMultipleTouchEnabled:(BOOL)enabled;
- (void)setBackgroundColor:(UIColor *)color;
@end
@interface UIWindow : UIView
- (void)makeKeyAndVisible;
- (void)setRootViewController:(id)controller;
@end
@interface UIViewController : UIResponder
- (void)setView:(UIView *)view;
@end
@interface UIScreen : NSObject
+ (UIScreen *)mainScreen;
- (CGRect)bounds;
@end
@interface UIApplication : UIResponder
- (void)setStatusBarHidden:(BOOL)hidden;
@end
@interface UIAcceleration : NSObject
- (double)x;
- (double)y;
- (double)z;
@end
@interface UIAccelerometer : NSObject
+ (UIAccelerometer *)sharedAccelerometer;
- (void)setUpdateInterval:(NSTimeInterval)interval;
- (void)setDelegate:(id)delegate;
@end
@interface UIDevice : NSObject
+ (UIDevice *)currentDevice;
- (void)beginGeneratingDeviceOrientationNotifications;
- (NSInteger)orientation;
@end
@interface NSNotificationCenter : NSObject
+ (NSNotificationCenter *)defaultCenter;
- (void)addObserver:(id)observer selector:(SEL)selector name:(NSString *)name object:(id)object;
@end
typedef struct { double x, y, z; } CMVector;
@interface CMAccelerometerData : NSObject
- (CMVector)acceleration;
@end
@interface CMGyroData : NSObject
- (CMVector)rotationRate;
@end
@interface CMAttitude : NSObject
- (double)roll;
- (double)pitch;
- (double)yaw;
@end
@interface CMDeviceMotion : NSObject
- (CMVector)gravity;
- (CMVector)userAcceleration;
- (CMVector)rotationRate;
- (CMAttitude *)attitude;
@end
@interface CMMagnetometerData : NSObject
- (CMVector)magneticField;
@end
@interface CMMotionManager : NSObject
- (BOOL)isDeviceMotionAvailable;
- (BOOL)isMagnetometerAvailable;
- (void)setDeviceMotionUpdateInterval:(NSTimeInterval)interval;
- (void)startDeviceMotionUpdates;
- (void)startMagnetometerUpdates;
- (CMDeviceMotion *)deviceMotion;
- (CMMagnetometerData *)magnetometerData;
- (BOOL)isAccelerometerAvailable;
- (BOOL)isGyroAvailable;
- (void)setAccelerometerUpdateInterval:(NSTimeInterval)interval;
- (void)setGyroUpdateInterval:(NSTimeInterval)interval;
- (void)startAccelerometerUpdates;
- (void)startGyroUpdates;
- (CMAccelerometerData *)accelerometerData;
- (CMGyroData *)gyroData;
@end
@interface NSTimer : NSObject
+ (NSTimer *)scheduledTimerWithTimeInterval:(NSTimeInterval)interval target:(id)target
    selector:(SEL)selector userInfo:(id)info repeats:(BOOL)repeats;
@end
extern NSString *const UIDeviceOrientationDidChangeNotification;

extern void NSLog(NSString *format, ...);
extern int UIApplicationMain(int argc, char *argv[], NSString *principal, NSString *delegate);

@interface ProbeView : UIView
@end

@implementation ProbeView
- (void)log:(const char *)phase touches:(NSSet *)touches event:(UIEvent *)event {
    NSLog(@"probe: %s %u of %u", phase, [touches count], [[event allTouches] count]);
}
- (void)touchesBegan:(NSSet *)touches withEvent:(UIEvent *)event {
    [self log:"began" touches:touches event:event];
}
- (void)touchesMoved:(NSSet *)touches withEvent:(UIEvent *)event {
    [self log:"moved" touches:touches event:event];
}
- (void)touchesEnded:(NSSet *)touches withEvent:(UIEvent *)event {
    [self log:"ended" touches:touches event:event];
}
- (void)touchesCancelled:(NSSet *)touches withEvent:(UIEvent *)event {
    [self log:"cancelled" touches:touches event:event];
}
@end

@interface ProbeDelegate : UIResponder {
    UIWindow *window;
    CMMotionManager *motion;
}
@end

@implementation ProbeDelegate
- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)options {
    [application setStatusBarHidden:YES];
    CGRect bounds = [[UIScreen mainScreen] bounds];
    window = [[UIWindow alloc] initWithFrame:bounds];
    ProbeView *view = [[[ProbeView alloc] initWithFrame:bounds] autorelease];
    [view setMultipleTouchEnabled:YES];
    [view setBackgroundColor:[UIColor colorWithWhite:0.2f alpha:1]];
    UIViewController *controller = [[UIViewController alloc] init];
    [controller setView:view];
    [window setRootViewController:controller];
    [window makeKeyAndVisible];
    UIDevice *device = [UIDevice currentDevice];
    [device beginGeneratingDeviceOrientationNotifications];
    [[NSNotificationCenter defaultCenter] addObserver:self selector:@selector(orientationChanged)
        name:UIDeviceOrientationDidChangeNotification object:nil];
    NSLog(@"probe: orientation %d", (int)[device orientation]);
    UIAccelerometer *accelerometer = [UIAccelerometer sharedAccelerometer];
    [accelerometer setUpdateInterval:1.0 / 30];
    [accelerometer setDelegate:self];
    motion = [[CMMotionManager alloc] init];
    NSLog(@"probe: motion available %d %d", (int)[motion isAccelerometerAvailable], (int)[motion isGyroAvailable]);
    [motion setAccelerometerUpdateInterval:1.0 / 30];
    [motion setGyroUpdateInterval:1.0 / 30];
    [motion startAccelerometerUpdates];
    [motion startGyroUpdates];
    [motion setDeviceMotionUpdateInterval:1.0 / 30];
    [motion startDeviceMotionUpdates];
    [motion startMagnetometerUpdates];
    [NSTimer scheduledTimerWithTimeInterval:0.5 target:self selector:@selector(readMotion)
        userInfo:nil repeats:YES];
    NSLog(@"probe: ready");
    return YES;
}

- (void)readMotion {
    CMAccelerometerData *acceleration = [motion accelerometerData];
    if (acceleration) {
        CMVector value = [acceleration acceleration];
        NSLog(@"probe: motion acceleration %.2f %.2f %.2f", value.x, value.y, value.z);
    }
    CMDeviceMotion *fused = [motion deviceMotion];
    if (fused) {
        CMVector gravity = [fused gravity];
        CMAttitude *attitude = [fused attitude];
        NSLog(@"probe: motion gravity %.2f %.2f %.2f", gravity.x, gravity.y, gravity.z);
        NSLog(@"probe: motion attitude %.2f %.2f %.2f", [attitude roll], [attitude pitch], [attitude yaw]);
    }
    CMMagnetometerData *field = [motion magnetometerData];
    if (field) {
        CMVector value = [field magneticField];
        NSLog(@"probe: motion field %.1f %.1f %.1f", value.x, value.y, value.z);
    }
    CMGyroData *rotation = [motion gyroData];
    if (rotation) {
        CMVector value = [rotation rotationRate];
        NSLog(@"probe: motion rotation %.2f %.2f %.2f", value.x, value.y, value.z);
    }
}

- (void)orientationChanged {
    NSLog(@"probe: orientation %d", (int)[[UIDevice currentDevice] orientation]);
}

- (void)accelerometer:(UIAccelerometer *)accelerometer didAccelerate:(UIAcceleration *)acceleration {
    NSLog(@"probe: acceleration %.2f %.2f %.2f", [acceleration x], [acceleration y], [acceleration z]);
}
@end

int main(int argc, char *argv[]) {
    return UIApplicationMain(argc, argv, nil, @"ProbeDelegate");
}
