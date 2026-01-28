import os
import sys
import filecmp

dir_a = sys.argv[1]
dir_b = sys.argv[2]

for root, _, files in os.walk(dir_a):
    for f in files:
        path_a = os.path.join(root, f)
        rel = os.path.relpath(path_a, dir_a)
        path_b = os.path.join(dir_b, rel)

        if not os.path.exists(path_b):
            print(f"缺失文件: {rel}")
            continue

        if not filecmp.cmp(path_a, path_b, shallow=False):
            print(f"内容不同: {rel}")
