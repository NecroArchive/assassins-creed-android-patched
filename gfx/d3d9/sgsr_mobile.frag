#version 450
precision highp float;

layout(set = 0, binding = 0) uniform sampler2D ps0;

layout(push_constant) uniform SgsrPushConstants {
    vec4 texInfo;         // xy = 1.0 / fullTexSize (e.g. 1/2800, 1/1280), zw = fullTexSize (2800, 1280)
    vec4 uvScaleAndFlags; // xy = srcRect / (dstSize * fullTexSize), z = enableSGSR, w = enableFilmicHDR
} pc;

layout(location = 0) out vec4 out_Target0;

#define EdgeThreshold (8.0 / 255.0)
#define EdgeSharpness 2.0

float fastLanczos2(float x)
{
    float wA = x - 4.0;
    float wB = x * wA - wA;
    wA *= wA;
    return wB * wA;
}

vec2 weightY(float dx, float dy, float c, vec3 data)
{
    float std = data.x;
    vec2 dir = data.yz;

    float x = ((dx * dir.x) + (dy * dir.y));
    x = x * x * std;

    float y = ((dx * dir.y) - (dy * dir.x));
    y = y * y;

    float z = y + x;
    float w = fastLanczos2(z);

    return vec2(w, w * c);
}

vec2 edgeDirection(vec4 left, vec4 right)
{
    vec2 dir;
    float RxLz = (right.x + (-left.z));
    float RzLx = (right.z + (-left.x));
    vec2 dXY = vec2((RxLz + RzLx), (RxLz + (-RzLx)));
    float dXYNorm = sqrt(dot(dXY, dXY));
    float rcpNorm = (dXYNorm > 1e-5) ? (1.0 / dXYNorm) : 0.0;
    dir.x = dXY.x * rcpNorm;
    dir.y = dXY.y * rcpNorm;
    return dir;
}

void main()
{
    // Maps destination pixel [0..dstW, 0..dstH] to normalized texture UV [0..srcW/texW, 0..srcH/texH]
    vec2 uv = gl_FragCoord.xy * pc.uvScaleAndFlags.xy;
    vec2 screenUV = uv * (pc.texInfo.zw * pc.uvScaleAndFlags.xy); // [0..1] across screen for vignette

    vec4 color;
    color.xyz = textureLod(ps0, uv, 0.0).xyz;
    color.w = 1.0;

    if (pc.uvScaleAndFlags.z > 0.5)
    {
        vec2 imgCoord = (uv * pc.texInfo.zw) + vec2(-0.5, 0.5);
        vec2 imgCoordPixel = floor(imgCoord);
        vec2 coord = imgCoordPixel * pc.texInfo.xy;
        vec2 pl = imgCoord - imgCoordPixel;

        // Qualcomm SGSR v1 hardware textureGather
        vec4 left = textureGather(ps0, coord, 1);

        float edgeVote = abs(left.z - left.y) + abs(color.y - left.y) + abs(color.y - left.z);

        if (edgeVote > EdgeThreshold)
        {
            coord.x += pc.texInfo.x;
            vec4 right = textureGather(ps0, coord + vec2(pc.texInfo.x, 0.0), 1);
            vec4 upDown;
            upDown.xy = textureGather(ps0, coord + vec2(0.0, -pc.texInfo.y), 1).wz;
            upDown.zw = textureGather(ps0, coord + vec2(0.0,  pc.texInfo.y), 1).yx;

            float max4 = max(max(left.y, left.z), max(right.x, right.w));
            float min4 = min(min(left.y, left.z), min(right.x, right.w));

            vec2 dir = edgeDirection(left, right);

            vec3 data;
            data.x = EdgeSharpness;
            data.yz = dir;

            vec2 aWY = weightY(pl.x,       pl.y + 1.0, upDown.x, data);
            aWY +=     weightY(pl.x - 1.0, pl.y + 1.0, upDown.y, data);
            aWY +=     weightY(pl.x - 1.0, pl.y - 2.0, upDown.z, data);
            aWY +=     weightY(pl.x,       pl.y - 2.0, upDown.w, data);
            aWY +=     weightY(pl.x + 1.0, pl.y - 1.0, left.x,   data);
            aWY +=     weightY(pl.x,       pl.y - 1.0, left.y,   data);
            aWY +=     weightY(pl.x,       pl.y,       left.z,   data);
            aWY +=     weightY(pl.x + 1.0, pl.y,       left.w,   data);
            aWY +=     weightY(pl.x - 1.0, pl.y - 1.0, right.x,  data);
            aWY +=     weightY(pl.x - 2.0, pl.y - 1.0, right.y,  data);
            aWY +=     weightY(pl.x - 2.0, pl.y,       right.z,  data);
            aWY +=     weightY(pl.x - 1.0, pl.y,       right.w,  data);

            float finalY = aWY.y / aWY.x;
            float maxY = max(max4, color.y);
            float minY = min(min4, color.y);
            finalY = clamp(EdgeSharpness * finalY, minY, maxY);

            float deltaY = finalY - color.y;
            color.xyz = clamp(color.xyz + deltaY, 0.0, 1.0);
        }
    }

    if (pc.uvScaleAndFlags.w > 0.5)
    {
        vec3 graded = max(vec3(0.0), (color.xyz - 0.020) * 1.02);
        graded = graded * (1.22 - 0.24 * graded);
        float luma = dot(graded, vec3(0.299, 0.587, 0.114));
        graded = mix(vec3(luma), graded, 1.28);
        graded = graded * vec3(1.02, 1.00, 0.96) - 0.010;

        vec2 d = gl_FragCoord.xy * pc.texInfo.xy - 0.5;
        float vig = 1.0 - dot(d, d) * 0.22;
        color.xyz = clamp(graded * vig, 0.0, 1.0);
    }

    out_Target0 = color;
}
