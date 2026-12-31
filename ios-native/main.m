#import <UIKit/UIKit.h>
#import <QuartzCore/QuartzCore.h>
#import <Metal/Metal.h>
#include <stdlib.h>
#include <string.h>

extern void rust_ios_start(void *layer, float w, float h, float scale);
extern void rust_ios_resize(float w, float h, float scale);
extern void rust_ios_frame(void);
extern void rust_ios_touch(int phase, float x, float y);
extern void rust_ios_keyboard_result(int req_id, const char *text);

static void send_text_result(int req_id, NSString *text) {
    const char *c = text ? [text UTF8String] : "";
    rust_ios_keyboard_result(req_id, c);
}

void ios_present_text_input(int req_id, const char *title, const char *initial, int is_password) {
    dispatch_async(dispatch_get_main_queue(), ^{
        UIViewController *root = UIApplication.sharedApplication.keyWindow.rootViewController;
        UIAlertController *alert = [UIAlertController alertControllerWithTitle:[NSString stringWithUTF8String:title] message:nil preferredStyle:UIAlertControllerStyleAlert];
        [alert addTextFieldWithConfigurationHandler:^(UITextField *tf) {
            tf.text = [NSString stringWithUTF8String:initial];
            tf.secureTextEntry = is_password ? YES : NO;
            tf.autocorrectionType = UITextAutocorrectionTypeNo;
            tf.autocapitalizationType = UITextAutocapitalizationTypeNone;
        }];
        [alert addAction:[UIAlertAction actionWithTitle:@"Hủy" style:UIAlertActionStyleCancel handler:^(UIAlertAction *a) {
            send_text_result(req_id, @"");
        }]];
        [alert addAction:[UIAlertAction actionWithTitle:@"OK" style:UIAlertActionStyleDefault handler:^(UIAlertAction *a) {
            send_text_result(req_id, alert.textFields.firstObject.text ?: @"");
        }]];
        [root presentViewController:alert animated:YES completion:nil];
    });
}

void ios_read_clipboard(int req_id) {
    dispatch_async(dispatch_get_main_queue(), ^{
        NSString *s = UIPasteboard.generalPasteboard.string ?: @"";
        send_text_result(req_id, s);
    });
}

void ios_save_token(const char *token) {
    if (!token) return;
    NSString *s = [NSString stringWithUTF8String:token];
    [[NSUserDefaults standardUserDefaults] setObject:s forKey:@"dl_user_token"];
    [[NSUserDefaults standardUserDefaults] synchronize];
}

char *ios_load_token(void) {
    NSString *s = [[NSUserDefaults standardUserDefaults] stringForKey:@"dl_user_token"];
    if (!s || s.length == 0) return NULL;
    return strdup([s UTF8String]);
}

void ios_clear_token(void) {
    [[NSUserDefaults standardUserDefaults] removeObjectForKey:@"dl_user_token"];
    [[NSUserDefaults standardUserDefaults] synchronize];
}

void ios_free_cstr(char *p) {
    if (p) free(p);
}

@interface MetalView : UIView
@property (nonatomic, strong) CADisplayLink *link;
@property (nonatomic, assign) BOOL started;
@end

@implementation MetalView
+ (Class)layerClass { return [CAMetalLayer class]; }
- (instancetype)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (self) {
        self.multipleTouchEnabled = NO;
        self.backgroundColor = [UIColor blackColor];
        CAMetalLayer *layer = (CAMetalLayer *)self.layer;
        layer.pixelFormat = MTLPixelFormatBGRA8Unorm;
        layer.framebufferOnly = YES;
    }
    return self;
}
- (void)didMoveToWindow {
    [super didMoveToWindow];
    if (self.window && !self.started) {
        self.started = YES;
        self.contentScaleFactor = UIScreen.mainScreen.scale;
        CAMetalLayer *layer = (CAMetalLayer *)self.layer;
        layer.contentsScale = self.contentScaleFactor;
        layer.drawableSize = CGSizeMake(self.bounds.size.width * self.contentScaleFactor, self.bounds.size.height * self.contentScaleFactor);
        rust_ios_start((__bridge void *)layer, self.bounds.size.width, self.bounds.size.height, self.contentScaleFactor);
        self.link = [CADisplayLink displayLinkWithTarget:self selector:@selector(tick)];
        [self.link addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
    }
}
- (void)layoutSubviews {
    [super layoutSubviews];
    self.contentScaleFactor = UIScreen.mainScreen.scale;
    CAMetalLayer *layer = (CAMetalLayer *)self.layer;
    layer.contentsScale = self.contentScaleFactor;
    layer.drawableSize = CGSizeMake(self.bounds.size.width * self.contentScaleFactor, self.bounds.size.height * self.contentScaleFactor);
    rust_ios_resize(self.bounds.size.width, self.bounds.size.height, self.contentScaleFactor);
}
- (void)tick { rust_ios_frame(); }
- (void)touchesBegan:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event {
    UITouch *t = touches.anyObject; CGPoint p = [t locationInView:self]; rust_ios_touch(0, p.x, p.y);
}
- (void)touchesMoved:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event {
    UITouch *t = touches.anyObject; CGPoint p = [t locationInView:self]; rust_ios_touch(1, p.x, p.y);
}
- (void)touchesEnded:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event {
    UITouch *t = touches.anyObject; CGPoint p = [t locationInView:self]; rust_ios_touch(2, p.x, p.y);
}
- (void)touchesCancelled:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event {
    UITouch *t = touches.anyObject; CGPoint p = [t locationInView:self]; rust_ios_touch(2, p.x, p.y);
}
@end

@interface AppDelegate : UIResponder <UIApplicationDelegate>
@property (nonatomic, strong) UIWindow *window;
@end
@implementation AppDelegate
- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    self.window = [[UIWindow alloc] initWithFrame:UIScreen.mainScreen.bounds];
    UIViewController *vc = [[UIViewController alloc] init];
    MetalView *mv = [[MetalView alloc] initWithFrame:self.window.bounds];
    mv.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
    vc.view = mv;
    self.window.rootViewController = vc;
    [self.window makeKeyAndVisible];
    return YES;
}
- (UIStatusBarStyle)preferredStatusBarStyle { return UIStatusBarStyleLightContent; }
@end

int main(int argc, char * argv[]) {
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil, NSStringFromClass([AppDelegate class]));
    }
}

