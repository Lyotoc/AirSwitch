// AirSwitch. Offline signed distance field model, in mm. The camera looks down -Z.
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <vector>
using namespace std;
using F = float;
F sat(F f) { return clamp(f, 0.f, 1.f); }
F sq(F x) { return x * x; }
F len2(F x, F y) { return sqrtf(x * x + y * y); }
F rounded(F x, F y, F r) {
    return len2(max(x + r, 0.f), max(y + r, 0.f)) + min(max(x, y) + r, 0.f) - r;
}
F blend(F x, F y, F r) { return min(x, y) - sq(max(0.f, r - abs(x - y))) * .25f / r; }
F curve(F t) {
    t = sat(t);
    return sq(t) * (3 - 2 * t);
}
F band(F x, F a, F b, F w) { return curve((x - a) / w) * curve((b - x) / w); }
struct V {
    F x, y, z;
    V operator+(V b) const { return {x + b.x, y + b.y, z + b.z}; }
    V operator-(V b) const { return {x - b.x, y - b.y, z - b.z}; }
    V operator*(F s) const { return {x * s, y * s, z * s}; }
    F dot(V b) const { return x * b.x + y * b.y + z * b.z; }
    F len() const { return sqrtf(dot(*this)); }
    V unit() const { return *this * (1 / len()); }
};
struct Rot {
    F c = 1, s = 0;
    Rot(F a = 0) {
        c = cosf(a * .017453293f);
        s = sinf(a * .017453293f);
    }
    void turn(F &x, F &y) const {
        F u = x * c - y * s;
        y = x * s + y * c;
        x = u;
    }
};
struct Pose {
    V pos;
    F scale;
    Rot pitch, yaw, roll;
    V local(V p) const {
        p = (p - pos) * (1 / scale);
        roll.turn(p.y, p.x);
        pitch.turn(p.z, p.y);
        yaw.turn(p.x, p.z);
        return p;
    }
};
struct Rig {
    Pose box, pods[2];
    Rot hinge;
    Rig(F frame) {
        auto step = [=](F a, F b) { return curve((frame - a) / (b - a)); };
        F pan = step(33, 59), drop = step(14, 31) - step(34, 56);
        F land = step(0, 13), open = step(6, 23) - step(40, 55);
        F sweep = step(32, 46) - step(46, 63);
        // Rotate the case into view, pitch the hinge back and settle on the right.
        box = {{82 * pan + 4 * sweep, -1 - 14 * drop - 6 * (1 - land), 0},
               1.93f - .075f * pan - .55f * drop - .28f * (1 - land),
               4 + 10 * open - 3 * pan,
               -42 * (1 - step(0, 22)) - 25 * sweep - 6 * pan,
               0};
        hinge = Rot(103 * open + 9 * (step(14, 23) - step(23, 30)));
        // Lift through the sockets first. Clear the front lip before panning apart.
        for (int i = 0; i < 2; i++) {
            F side = i ? 1 : -1, lift = step(20 + i, 35 + i);
            F travel = step(31 + i, 57 + i), spread = step(29, 45) - step(45, 62);
            F twirl = step(24 + i, 55 + i);
            F size = box.scale * (1 - travel) + 2.96f * travel;
            F x = 11.3f * side * box.scale;
            F y = box.pos.y + box.scale * 9.3f;
            F z = 0;
            box.yaw.turn(z, x);
            box.pitch.turn(y, z);
            F endX = i ? -19 : -97;
            pods[i] = {{x * (1 - travel) + endX * travel + side * spread * 8,
                        y * (1 - lift) + lift * (35 - 17 * travel + spread * 2),
                        z + 53 * step(31 + i, 42 + i)},
                       size,
                       6 + 7 * lift - 15 * travel,
                       side * (2 + 44 * twirl + 22 * spread),
                       side * (3 + 15 * spread + 8 * travel)};
        }
    }
    F shell(V p, bool lid) const {
        F x = abs(p.x);
        F border = rounded(x - 25.f, abs(p.y) - 23.f, 13.f);
        F outer = rounded(border, abs(p.z) - 10.6f + .0011f * (x * x + p.y * p.y), 9.5f);
        F cut = lid ? 8.14f - p.y : p.y - 7.96f;
        F form = rounded(outer, cut, .24f);
        if (form > 5)
            return form;
        // Paired curved recesses and the thumb groove in the front lip.
        F cavity = V{(x - 10.8f) * .85f, p.y - 8, p.z}.len() - 8.25f;
        if (!lid)
            cavity = blend(cavity, rounded(len2(x - 14.6f, p.z) - 3.5f, -p.y - 18, 1), 2.f);
        F groove = V{max(0.f, x - 6.f) * .55f, (p.y - 8.8f) * 1.55f, p.z - 10.64f}.len() - 2.3f;
        return -blend(-form, min(cavity, groove), .6f);
    }
    F pod(V p) const {
        F x = p.x, y = p.y, z = p.z;
        F d = V{x * .91f, y, z * 1.03f}.len() - 7.65f;
        F tip = V{(x - 5.5f) * 1.11f, y * .94f + .6f, (z - 1.5f) * 1.12f}.len() - 5.3f;
        d = blend(d, tip, 3.7f);
        F rad = 3.15f + .17f * sat((y + 20) / 18);
        F stem = rounded(len2(x + 5.15f, z * .93f) - rad, abs(y + 10) - 12, 1.f);
        return blend(d, stem, 3.55f);
    }
    F sample(V p, int &part) const {
        V q = box.local(p);
        F body = shell(q, false);
        q = q - V{0, 8, -9.7};
        hinge.turn(q.y, q.z);
        q = q + V{0, 8, -9.7};
        F lid = shell(q, true);
        F d = min(lid, body) * box.scale;
        part = lid < body ? 1 : 0;
        for (int i = 0; i < 2; i++) {
            V b = pods[i].local(p);
            if (i)
                b.x = -b.x;
            F e = pod(b) * pods[i].scale;
            if (e < d) {
                d = e;
                part = i + 2;
            }
        }
        return d;
    }
    F dist(V p) const {
        int part;
        return sample(p, part);
    }
    V shade(V p, int part) const {
        V dx{.04, 0, 0}, dy{0, .04, 0}, dz{0, 0, .04};
        V n = V{dist(p + dx) - dist(p - dx), dist(p + dy) - dist(p - dy), dist(p + dz) - dist(p - dz)}
                  .unit();
        F ao = 0;
        for (F r : {.6f, 2.f, 4.f, 8.f, 14.f, 22.f})
            ao += sat(1 - dist(p + n * r) / r);
        ao = 1 - min(ao * .18f, .69f);
        V refl = n * (2 * n.z) - V{0, 0, 1};
        F key = n.dot({-.32, .72, .61});
        F base = .806f + .168f * key + .048f * n.z - .123f * sq(1 - n.z);
        F strip = band(refl.x, -.89f, -.24f, .215f) * band(refl.y, -.18f, 1.1f, .22f);
        F rim = band(abs(n.x), .78f, 1.16f, .15f);
        F kick = band(refl.y, .56f, .99f, .21f) * band(refl.x, .19f, .94f, .2f);
        F floor = band(refl.y, -1.12f, -.66f, .24f) * band(n.y, -.63f, .05f, .22f);
        F dark = band(refl.x, .78f, 1.24f, .18f) * band(n.x, .08f, .99f, .19f);
        F tone = (base + strip * .096f + rim * .146f + kick * .106f + floor * .10f - dark * .12f) * ao;
        if (part < 2) {
            V q = box.local(p);
            if (abs(q.x) < 1.08f && q.z > 9) {
                F r = len2(q.x, q.y - .4f);
                if (r < .88f)
                    tone = .52f + .15f * n.z;
            }
            if (part == 0)
                tone -= .07f * band(q.y, 6.f, 8.f, 1.f);
        } else {
            V b = pods[part - 2].local(p);
            if (part == 3)
                b.x = -b.x;
            F x = b.x, y = b.y, z = b.z;
            F driver = len2((z - 1.6f) * 1.42f, y + .55f);
            F vent = rounded(abs(x + 4.55f) - .87f, abs(y - 1.85f) - 2.54f, .83f);
            F sensor = len2(x + 4.4f, y + 2.69f);
            F slit = rounded(abs(z) - .89f, abs(y - 1.27f) - 3.68f, .86f);
            bool mesh = (x > 7.1f && driver < 4.48f) || (z > 3 && vent < 0) || (x < -6.5f && slit < 0);
            if (mesh) {
                F grill = sq(cosf(y * 7.6f) * sinf((x + z) * 8.7f));
                F v = .069f + .09f * grill + .10f * strip + .08f * kick + .062f * n.y;
                if (driver > 4.05f && x > 7.1f)
                    v = .045f + .17f * n.y;
                return V{v, v + .007f, v + .015f} * ao;
            }
            if (z > 3 && sensor < 1.03f)
                return V{.065, .072, .092} * (1 + 1.7f * strip);
            if (y < -20.6f)
                tone = .45f + .30f * sinf((x + 5) * 1.45f) + .2f * rim + .28f * n.z;
            if (z > 1.1f && y < -7 && rounded(abs(x + 4.5f) - .83f, abs(y + 13) - 4.65f, .82f) < 0)
                tone -= .061f + .076f * (x + 4.5f);
        }
        return {tone * .997f, tone * 1.001f, tone * 1.017f + .013f * (1 - tone)};
    }
    // Soft contact shadows in the same coordinate system as the moving objects.
    F shadow(F x, F y) const {
        if (y > -37)
            return 0;
        F value = .19f * expf(-sq((x - box.pos.x) / 29) - sq((y + 49) / 3.4f));
        for (int i = 0; i < 2; i++) {
            F reach = curve((pods[i].scale - 2.15f) / .81f);
            value += .16f * reach *
                     expf(-sq((x - pods[i].pos.x + (i ? -14 : 14)) / 15) - sq((y + 51) / 2.95f));
        }
        return value;
    }
    bool trace(F x, F y, V &color) const {
        V p{x, y, 92};
        for (int i = 0; i < 112 && p.z > -72; i++) {
            int part;
            F d = sample(p, part);
            if (d < .024f) {
                color = shade(p, part);
                return true;
            }
            p.z -= d * .85f;
        }
        return false;
    }
};
int main(int argc, char **argv) {
    if (argc != 5 || atoi(argv[1]) <= 0 || atoi(argv[1]) > 2048 || atoi(argv[2]) <= 0 ||
        atoi(argv[2]) > 8)
        return 1;
    int w = atoi(argv[1]), h = w * 5 / 12, ss = atoi(argv[2]);
    vector<unsigned char> data(w * h * 4);
    FILE *file = fopen(argv[4], "wb");
    if (!file)
        return 1;
    for (int f = 0; f < 64; f++) {
        if (atoi(argv[3]) > 0 && f % atoi(argv[3]) && f != 63)
            continue;
        Rig rig(f);
#pragma omp parallel for schedule(dynamic, 4)
        for (int j = 0; j < h; j++)
            for (int i = 0; i < w; i++) {
                V c{};
                int hit = 0;
                for (int a = 0; a < ss; a++)
                    for (int b = 0; b < ss; b++) {
                        F x = ((i + (a + .5f) / ss) / w - .5f) * 288,
                          y = (.5f - (j + (b + .5f) / ss) / h) * 120;
                        V light;
                        if (rig.trace(x, y, light)) {
                            c = c + light;
                            hit++;
                        }
                    }
                c = c * (1.f / max(1, hit));
                F alpha = hit / float(ss * ss);
                if (!hit) {
                    alpha = rig.shadow((i + .5f) * 288 / w - 144, 60 - (j + .5f) * 120 / h);
                    if (alpha > 0)
                        c = {.17, .21, .31};
                }
                int offset = (j * w + i) * 4;
                for (F channel : {c.x, c.y, c.z, alpha})
                    data[offset++] = (unsigned char)(sat(channel) * 255 + .5f);
            }
        if (fwrite(data.data(), 1, data.size(), file) != data.size())
            return 1;
    }
    return fclose(file);
}
