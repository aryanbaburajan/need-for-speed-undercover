"""Optional ARM patches for the hash-checked PlayBook 1.4.11.0 executable."""
from struct import pack


# IDs 20–28 are traffic and placeholder entries in this release.
# IDs 2 and 3 are the Mazdaspeed3 and Golf GTI hatchbacks.
GARAGE_SLOTS = 29
ROSTER = tuple(car for car in range(20) if car not in (2, 3))


def unlocked_patches():
    patches = []

    def write(address, *words):
        patches.append((address - 0x100000, list(pack(f"<{len(words)}I", *words))))

    def branch(source, target, condition=0xE):
        return (condition << 28) | 0x0A000000 | (((target - source - 8) >> 2) & 0xFFFFFF)

    def call(source, target):
        return branch(source, target) | 0x01000000

    def return_int(address, value):
        write(address, 0xE3A00000 | value, 0xE12FFF1E)

    # Jump to the original startup path that selects the menu or garage.
    write(0x1D0E68, branch(0x1D0E68, 0x1D0EE8))

    # Career event and district gates, Quick Race menu gates, and car availability.
    return_int(0x110ADC, 1)  # AppEngine::isEventUnlocked
    return_int(0x111BA4, 0)  # AppEngine::isSectorLocked
    return_int(0x1C41BC, 0)  # SceneMenu::isEventLocked
    return_int(0x1C41E4, 0)  # SceneMenu::isSectorLocked
    # Keep the Career and Quick Race stock selectors on the same roster.
    car_allowed = 0x111CB0  # AppEngine::isCarUnlocked
    allowed_mask = sum(1 << car for car in ROSTER)
    write(car_allowed,
          0xE3510014,  # cmp r1, #20
          0x23A00000, 0x212FFF1E,  # return 0 for IDs outside the player roster
          0xE3003000 | ((allowed_mask & 0xF000) << 4) | (allowed_mask & 0xFFF),
          0xE3403000 | (allowed_mask >> 16),  # movw/movt r3, allowed mask
          0xE1A03133,  # lsr r3, r3, r1
          0xE2030001, 0xE12FFF1E)  # return the low bit
    write(0x1CED70, call(0x1CED70, car_allowed))  # stock car list builder

    # The bypassed tutorial setup provides space for both cash initialization
    # paths. Use the game's own prize-money ceiling of 99,999,999.
    reset_cash = 0x1D0E7C
    load_cash = 0x1D0E88
    write(0x11DEC0, branch(0x11DEC0, reset_cash))
    write(reset_cash, 0xE30E20FF, 0xE34025F5, branch(reset_cash + 8, 0x11DEC4))
    write(0x11F370, branch(0x11F370, load_cash))
    write(load_cash, 0xE30E00FF, 0xE34005F5, 0xE583071C,
          branch(load_cash + 12, 0x11F374))
    # Reuse the real purchase path so owned-car lists, default paint, and
    # tuner data are populated together. Run after profile load and after
    # the New Career reset, preserving purchases already present in a save.
    tutorial_update = 0x1B8DD0  # SceneGame::updateTutorial
    write(tutorial_update, 0xE12FFF1E)  # bx lr
    load_garage = tutorial_update + 4
    reset_garage = load_garage + 16
    seed_garage = reset_garage + 12
    write(0x12A22C, call(0x12A22C, load_garage))
    write(0x1C46C0, call(0x1C46C0, reset_garage))
    write(load_garage,
          0xE92D4070,  # push {r4-r6, lr}
          0xE1A04000,  # mov r4, r0
          call(load_garage + 8, 0x11F270),  # loadRMSGameData
          branch(load_garage + 12, seed_garage))
    write(reset_garage,
          0xE92D4070,  # push {r4-r6, lr}
          0xE1A04000,  # mov r4, r0
          call(reset_garage + 8, 0x11DE90))  # resetRMSGameData
    loop = seed_garage + 4
    next_car = loop + 56
    sort_garage = next_car + 8
    write(seed_garage,
          0xE3A06000,  # mov r6, #0
          0xE3560014,  # cmp r6, #20
          branch(loop + 4, sort_garage, 0xA),  # bge sort_garage
          0xE1A01006,  # mov r1, r6
          call(loop + 12, car_allowed),
          0xE3500000,  # cmp r0, #0
          branch(loop + 20, next_car, 0),  # beq next car
          0xE1A00004, 0xE1A01006,  # mov r0, r4; mov r1, r6
          call(loop + 32, 0x11099C),  # careerCarOwned
          0xE3500000,
          branch(loop + 40, next_car, 1),  # bne next car
          0xE1A00004, 0xE1A01006,
          call(loop + 52, 0x11110C),  # purchaseCareerCar
          0xE2866001,  # add r6, r6, #1
          branch(loop + 60, loop))

    # Compact the saved list in game order. Upgrade data is keyed by car ID.
    write(sort_garage, 0xE5945754, 0xE5955008)  # owned-car array data pointer
    cursor = sort_garage + 8
    for index, car in enumerate(ROSTER + (-1,) * (GARAGE_SLOTS - len(ROSTER))):
        offset = index * 2
        write(cursor,
              0xE3A03000 | car if car >= 0 else 0xE3E03000,
              0xE1C530B0 | ((offset & 0xF0) << 4) | (offset & 0xF))  # strh
        cursor += 8

    write(cursor,
          0xE3A03000 | len(ROSTER), 0xE5C437EC,  # owned count
          0xE30E30FF, 0xE34035F5,  # movw/movt r3, 99,999,999
          0xE584371C,  # career cash
          0xE3A03001, 0xE5843710,  # intro completed
          0xE5D41719,  # load active Career car
          call(cursor + 32, car_allowed),
          0xE3500000, 0x03A03000, 0x05C43719,  # choose starter if excluded
          0xE5D41800,  # load Quick Race override
          call(cursor + 52, car_allowed),
          0xE3500000, 0x03E03000, 0x05C43800,  # fall back to Career car
          0xE8BD8070)  # pop {r4-r6, pc}

    # The New Career transition also starts its own tutorial race.
    write(0x1D3E58,
          call(0x1D3E58, 0x1C46B4),  # startNewCareer
          0xE3A03026, 0xE584313C,  # queue state 38 (career sector selection)
          0xE1A00004,  # mov r0, r4
          call(0x1D3E68, 0x1D0754),  # stateTransitionIn
          0xE8BD8010)  # pop {r4, pc}
    # The warehouse icon exit animation can finish visually while its menu
    # state still waits. Enter the map through its normal initializer directly.
    race_map = 0x1B9040
    write(0x1D1BC4, call(0x1D1BC4, race_map))
    write(race_map,
          0xE92D4070,  # push {r4-r6, lr}
          0xE580113C,  # str r1, [r0, #316] (pending scene)
          0xE1A04000,  # mov r4, r0
          0xE5945004,  # ldr r5, [r4, #4] (AppEngine)
          0xE2856E44, 0xE286600C,  # quad manager = AppEngine + 1100
          0xE1A00006, 0xE3A01037, 0xE3A02000,
          call(race_map + 36, 0x176464),  # hide warehouse icon group 55
          0xE1A00006, 0xE3A0103B, 0xE3A02000,
          call(race_map + 52, 0x176464),  # hide warehouse title group 59
          0xE3A03000, 0xE585398C,  # reset the icon menu phase
          0xE1A00004,
          call(race_map + 68, 0x1D0754),  # stateTransitionIn
          0xE8BD8070)
    # Save confirmed garage changes with the game's regular serializer before
    # leaving the menu, without waiting for the background save thread.
    save_garage = race_map + 76
    write(save_garage,
          0xE92D401F,  # push {r0-r4, lr}
          0xE5940004,  # ldr r0, [r4, #4] (AppEngine)
          call(save_garage + 8, 0x127308),  # saveRMSGameData
          0xE8BD801F)  # pop {r0-r4, pc}
    for confirmation in (0x1D13CC, 0x1D14B4, 0x1D155C, 0x1D15E4, 0x1D1684,
                         0x1D1708, 0x1D17D4, 0x1D1820, 0x1D18C0, 0x1D1950,
                         0x1D1FC8):
        write(confirmation, call(confirmation, save_garage))

    return_int(0x110A88, 1)  # AppEngine::getEventTypeHintShown
    return patches
