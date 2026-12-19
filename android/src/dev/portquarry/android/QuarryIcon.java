package dev.portquarry.android;

import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.drawable.Drawable;

final class QuarryIcon extends Drawable {
    enum Shape { DEVICE, FOLDER, HOME, SETTINGS }

    private final Shape shape;
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);

    QuarryIcon(Shape shape, int color) {
        this.shape = shape;
        paint.setStyle(Paint.Style.STROKE);
        paint.setStrokeCap(Paint.Cap.ROUND);
        paint.setStrokeJoin(Paint.Join.ROUND);
        paint.setStrokeWidth(1.8f);
        paint.setColor(color);
    }

    @Override public void draw(Canvas canvas) {
        Rect bounds = getBounds();
        int saved = canvas.save();
        canvas.translate(bounds.left, bounds.top);
        canvas.scale(bounds.width() / 24f, bounds.height() / 24f);
        switch (shape) {
            case DEVICE:
                canvas.drawRoundRect(6, 2.5f, 18, 21.5f, 2.7f, 2.7f, paint);
                canvas.drawLine(10, 5.5f, 14, 5.5f, paint);
                canvas.drawLine(11.4f, 18.7f, 12.6f, 18.7f, paint);
                break;
            case FOLDER:
                line(canvas, 3, 7, 3, 18, 21, 18, 21, 8, 12, 8, 9, 5, 3, 5, 3, 7);
                canvas.drawLine(3, 11, 21, 11, paint);
                break;
            case HOME:
                canvas.drawRoundRect(5, 5, 19, 19, 3, 3, paint);
                break;
            case SETTINGS:
                canvas.drawCircle(12, 12, 6.5f, paint);
                canvas.drawCircle(12, 12, 2.5f, paint);
                for (int tooth = 0; tooth < 8; tooth++) {
                    canvas.drawLine(12, 2.2f, 12, 5.1f, paint);
                    canvas.rotate(45, 12, 12);
                }
                break;
        }
        canvas.restoreToCount(saved);
    }

    private void line(Canvas canvas, float... points) {
        Path path = new Path();
        path.moveTo(points[0], points[1]);
        for (int index = 2; index < points.length; index += 2) {
            path.lineTo(points[index], points[index + 1]);
        }
        canvas.drawPath(path, paint);
    }

    @Override public void setAlpha(int alpha) { paint.setAlpha(alpha); invalidateSelf(); }
    @Override public void setColorFilter(ColorFilter filter) { paint.setColorFilter(filter); invalidateSelf(); }
    @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
}
