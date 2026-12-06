#version 450
precision highp float;
precision mediump int;


layout(set = 0, binding = 0) uniform sampler2D ps0;

layout(push_constant) uniform SgsrPushConstants {
    vec4 texInfo;         // xy = 1.0 / fullTexSize, zw = fullTexSize
    vec4 uvScaleAndFlags; // xy = srcRect / (dstSize * fullTexSize), z = enableSGSR, w = unused
    vec4 srcOffsetAndDst; // xy = srcOffset / fullTexSize, zw = dstOffset
} pc;

layout(location = 0) out vec4 out_Target0;

#define EdgeThreshold (8.0 / 255.0)
#define EdgeSharpness 2.0

mediump float fastLanczos2(mediump float x)
{
    mediump float wA = x - 4.0;
    mediump float wB = x * wA - wA;
    wA *= wA;
    return wB * wA;
}

mediump vec2 weightY(mediump float dx, mediump float dy, mediump float c, mediump vec3 data)
{
    mediump float std = data.x;
    mediump vec2 dir = data.yz;

    mediump float x = ((dx * dir.x) + (dy * dir.y));
    x = x * x * std;

    mediump float y = ((dx * dir.y) - (dy * dir.x));
    y = y * y;

    // Clamped to 4.0 to eliminate negative-lobe dark overshadow
    mediump float z = min(y + x, 4.0);
    mediump float w = fastLanczos2(z);

    return vec2(w, w * c);
}

mediump vec2 edgeDirection(mediump vec4 left, mediump vec4 right)
{
    mediump float RxLz = (right.x + (-left.z));
    mediump float RzLx = (right.z + (-left.x));
    mediump vec2 dXY = vec2((RxLz + RzLx), (RxLz + (-RzLx)));
    mediump float dXYNorm = sqrt(dot(dXY, dXY));
    mediump float rcpNorm = (dXYNorm > 1e-5) ? (1.0 / dXYNorm) : 0.0;
    return dXY * rcpNorm;
}

void main()
{
    // Account for dstRect.offset and srcRect.offset so image never shifts or ghosts
    vec2 localCoord = gl_FragCoord.xy - pc.srcOffsetAndDst.zw;
    vec2 uv = pc.srcOffsetAndDst.xy + (localCoord * pc.uvScaleAndFlags.xy);

    mediump vec4 color;
    color.xyz = textureLod(ps0, uv, 0.0).xyz;
    color.w = 1.0;

    if (pc.uvScaleAndFlags.z > 0.5)
    {
        vec2 imgCoord = (uv * pc.texInfo.zw) + vec2(-0.5, 0.5);
        vec2 imgCoordPixel = floor(imgCoord);
        vec2 coord = imgCoordPixel * pc.texInfo.xy;
        mediump vec2 pl = imgCoord - imgCoordPixel;

        mediump vec4 left = textureGather(ps0, coord, 1);
        mediump float edgeVote = abs(left.z - left.y) + abs(color.y - left.y) + abs(color.y - left.z);

        if (edgeVote > EdgeThreshold)
        {
            coord.x += pc.texInfo.x;
            mediump vec4 right = textureGather(ps0, coord + vec2(pc.texInfo.x, 0.0), 1);
            mediump vec4 upDown;
            upDown.xy = textureGather(ps0, coord + vec2(0.0, -pc.texInfo.y), 1).wz;
            upDown.zw = textureGather(ps0, coord + vec2(0.0,  pc.texInfo.y), 1).yx;

            mediump float max4 = max(max(left.y, left.z), max(right.x, right.w));
            mediump float min4 = min(min(left.y, left.z), min(right.x, right.w));

            mediump vec2 dir = edgeDirection(left, right);
            mediump vec3 data = vec3(EdgeSharpness, dir);

            mediump vec2 aWY = weightY(pl.x,       pl.y + 1.0, upDown.x, data);
            aWY +=             weightY(pl.x - 1.0, pl.y + 1.0, upDown.y, data);
            aWY +=             weightY(pl.x - 1.0, pl.y - 2.0, upDown.z, data);
            aWY +=             weightY(pl.x,       pl.y - 2.0, upDown.w, data);
            aWY +=             weightY(pl.x + 1.0, pl.y - 1.0, left.x,   data);
            aWY +=             weightY(pl.x,       pl.y - 1.0, left.y,   data);
            aWY +=             weightY(pl.x,       pl.y,       left.z,   data);
            aWY +=             weightY(pl.x + 1.0, pl.y,       left.w,   data);
            aWY +=             weightY(pl.x - 1.0, pl.y - 1.0, right.x,  data);
            aWY +=             weightY(pl.x - 2.0, pl.y - 1.0, right.y,  data);
            aWY +=             weightY(pl.x - 2.0, pl.y,       right.z,  data);
            aWY +=             weightY(pl.x - 1.0, pl.y,       right.w,  data);

            // Removed the erroneous 'EdgeSharpness *' multiplier on finalY
            mediump float finalY = aWY.y / max(aWY.x, 1e-5);
            mediump float maxY = max(max4, color.y);
            mediump float minY = min(min4, color.y);
            finalY = clamp(finalY, minY, maxY);

            mediump float deltaY = finalY - color.y;
            color.xyz = clamp(color.xyz + deltaY, 0.0, 1.0);
        }
    }

    out_Target0 = color;
}
