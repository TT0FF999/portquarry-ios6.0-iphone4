package dev.portquarry.android;

import android.Manifest;
import android.app.Activity;
import android.content.pm.PackageManager;
import android.graphics.ImageFormat;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.os.Handler;
import android.os.SystemClock;
import android.util.Log;
import android.util.Size;

import java.util.Collections;

final class CameraFeed {
    private static final int REQUEST = 14;
    private final Activity activity;
    private final Handler worker;
    private final CameraManager manager;
    private CameraDevice device;
    private CameraCaptureSession session;
    private ImageReader reader;
    private boolean requested;
    private boolean attempted;
    private boolean askedPermission;
    private int generation;
    private long nextFrame;

    CameraFeed(Activity activity, Handler worker) {
        this.activity = activity;
        this.worker = worker;
        manager = activity.getSystemService(CameraManager.class);
    }

    // All camera and lifecycle callbacks enter on the guest worker, which owns the Rust session.
    void update(boolean active) {
        if (!active) {
            stop();
            return;
        }
        requested = true;
        if (attempted || manager == null) return;
        if (activity.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            if (!askedPermission && activity.getPackageManager().hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)) {
                askedPermission = true;
                activity.runOnUiThread(() -> {
                    if (!activity.isFinishing() && !activity.isDestroyed()) {
                        activity.requestPermissions(new String[] {Manifest.permission.CAMERA}, REQUEST);
                    }
                });
            }
            return;
        }

        attempted = true;
        final int token = ++generation;
        try {
            String[] cameras = manager.getCameraIdList();
            String selected = null;
            CameraCharacteristics info = null;
            for (String id : cameras) {
                CameraCharacteristics candidate = manager.getCameraCharacteristics(id);
                Integer facing = candidate.get(CameraCharacteristics.LENS_FACING);
                if (selected == null || (facing != null && facing == CameraCharacteristics.LENS_FACING_BACK)) {
                    selected = id;
                    info = candidate;
                }
                if (facing != null && facing == CameraCharacteristics.LENS_FACING_BACK) break;
            }
            if (selected == null) return;
            StreamConfigurationMap streams = info.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
            Size size = closestSize(streams == null ? null : streams.getOutputSizes(ImageFormat.YUV_420_888));
            if (size == null) return;
            Integer orientation = info.get(CameraCharacteristics.SENSOR_ORIENTATION);
            int rotation = orientation == null ? 0 : orientation;
            reader = ImageReader.newInstance(size.getWidth(), size.getHeight(), ImageFormat.YUV_420_888, 2);
            ImageReader configuredReader = reader;
            configuredReader.setOnImageAvailableListener(source -> frame(source, rotation, token), worker);
            manager.openCamera(selected, new CameraDevice.StateCallback() {
                @Override
                public void onOpened(CameraDevice opened) {
                    if (token != generation) {
                        opened.close();
                        return;
                    }
                    device = opened;
                    configure(opened, configuredReader, token);
                }

                @Override
                public void onDisconnected(CameraDevice closed) {
                    closed.close();
                    if (token == generation) clear();
                }

                @Override
                public void onError(CameraDevice closed, int error) {
                    closed.close();
                    if (token == generation) clear();
                }
            }, worker);
        } catch (CameraAccessException | RuntimeException error) {
            fail(error);
        }
    }

    @SuppressWarnings("deprecation") // This callback form also supports Android 7.
    private void configure(CameraDevice camera, ImageReader input, int token) {
        try {
            CaptureRequest.Builder request = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
            request.addTarget(input.getSurface());
            camera.createCaptureSession(Collections.singletonList(input.getSurface()),
                new CameraCaptureSession.StateCallback() {
                    @Override
                    public void onConfigured(CameraCaptureSession configured) {
                        if (token != generation) {
                            configured.close();
                            return;
                        }
                        session = configured;
                        try {
                            configured.setRepeatingRequest(request.build(), null, worker);
                        } catch (CameraAccessException | RuntimeException error) {
                            fail(error);
                        }
                    }

                    @Override
                    public void onConfigureFailed(CameraCaptureSession failed) {
                        failed.close();
                        if (token == generation) clear();
                    }
                }, worker);
        } catch (CameraAccessException | RuntimeException error) {
            fail(error);
        }
    }

    private void frame(ImageReader input, int rotation, int token) {
        if (token != generation) return;
        try (Image image = input.acquireLatestImage()) {
            long now = SystemClock.uptimeMillis();
            if (image == null || now < nextFrame) return;
            nextFrame = now + 100;
            Image.Plane[] p = image.getPlanes();
            NativeRuntime.nativeCameraFrame(image.getWidth(), image.getHeight(), rotation,
                p[0].getBuffer().slice(), p[0].getRowStride(), p[0].getPixelStride(),
                p[1].getBuffer().slice(), p[1].getRowStride(), p[1].getPixelStride(),
                p[2].getBuffer().slice(), p[2].getRowStride(), p[2].getPixelStride());
        } catch (RuntimeException error) {
            fail(error);
        }
    }

    private static Size closestSize(Size[] sizes) {
        if (sizes == null) return null;
        Size closest = null;
        int best = Integer.MAX_VALUE;
        for (Size size : sizes) {
            int width = Math.max(size.getWidth(), size.getHeight());
            int height = Math.min(size.getWidth(), size.getHeight());
            int score = Math.abs(width - 640) + Math.abs(height - 480);
            if (score < best) {
                best = score;
                closest = size;
            }
        }
        return closest;
    }

    void stop() {
        if (!requested) return;
        requested = false;
        attempted = false;
        clear();
    }

    private void fail(Exception error) {
        Log.w("PortQuarry", "Camera preview unavailable", error);
        clear();
    }

    private void clear() {
        ++generation;
        if (session != null) session.close();
        if (device != null) device.close();
        if (reader != null) reader.close();
        session = null;
        device = null;
        reader = null;
        nextFrame = 0;
        NativeRuntime.nativeClearCamera();
    }
}
