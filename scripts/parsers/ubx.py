from types import SimpleNamespace

import numpy as np

SYNC = b"\xb5\x62"
WEEK_S = 604800.0
GPS_EPOCH_UNIX = 315964800.0
DEFAULT_LEAP_S = 18

CLASS_NAME = {
    0x01: "nav", 0x02: "rxm", 0x04: "inf", 0x05: "ack", 0x06: "cfg", 0x09: "upd", 0x0A: "mon",
    0x0B: "aid", 0x0D: "tim", 0x10: "esf", 0x13: "mga", 0x21: "log", 0x27: "sec", 0x28: "hnr",
    0x29: "nav2",
}
GNSS_LETTER = {0: "G", 1: "S", 2: "E", 3: "C", 4: "M", 5: "J", 6: "R", 7: "I"}
SIGNAL_NAME = {
    (0, 0): "L1CA", (0, 3): "L2CL", (0, 4): "L2CM", (0, 6): "L5I", (0, 7): "L5Q",
    (1, 0): "L1CA",
    (2, 0): "E1C", (2, 1): "E1B", (2, 3): "E5aI", (2, 4): "E5aQ", (2, 5): "E5bI", (2, 6): "E5bQ",
    (2, 8): "E6B", (2, 9): "E6C", (2, 10): "E6A",
    (3, 0): "B1ID1", (3, 1): "B1ID2", (3, 2): "B2ID1", (3, 3): "B2ID2", (3, 4): "B3ID1",
    (3, 5): "B1Cp", (3, 6): "B1Cd", (3, 7): "B2ap", (3, 8): "B2ad", (3, 10): "B3ID2",
    (5, 0): "L1CA", (5, 1): "L1S", (5, 4): "L2CM", (5, 5): "L2CL", (5, 8): "L5I", (5, 9): "L5Q",
    (6, 0): "L1OF", (6, 2): "L2OF",
    (7, 0): "L5A",
}
OPAQUE_NAME = {
    (0x02, 0x36): "rxm_spartnkey", (0x02, 0x80): "rxm_measd12", (0x02, 0x82): "rxm_measc12",
    (0x02, 0x84): "rxm_meas20", (0x02, 0x86): "rxm_meas50", (0x13, 0x80): "mga_dbd",
}
NAV_ITOW_OFFSET = {
    0x01: 0, 0x02: 0, 0x03: 0, 0x04: 0, 0x05: 0, 0x06: 0, 0x07: 0, 0x09: 4, 0x11: 0, 0x12: 0,
    0x13: 4, 0x14: 4, 0x17: 0, 0x20: 0, 0x21: 0, 0x22: 0, 0x23: 0, 0x24: 0, 0x25: 0, 0x26: 0,
    0x27: 0, 0x28: 0, 0x30: 0, 0x31: 0, 0x32: 0, 0x34: 0, 0x35: 0, 0x36: 0, 0x39: 0, 0x3B: 4,
    0x3C: 4, 0x3D: 0, 0x42: 0, 0x43: 0, 0x60: 0, 0x61: 0, 0x62: 12, 0x63: 0,
}
ITOW_OFFSET = {
    cls << 8 | msg_id: at for cls in (0x01, 0x29) for msg_id, at in NAV_ITOW_OFFSET.items()
} | {0x1010: 0, 0x1014: 0, 0x1015: 8, 0x2800: 0, 0x2801: 0, 0x2802: 8}
LEGACY_SV_RANGES = (
    (1, 32, 0, 0), (33, 64, 3, 27), (65, 96, 6, 64), (120, 158, 1, 0), (159, 163, 3, 158), (173, 182, 4, 172),
    (193, 202, 5, 192), (211, 246, 2, 210), (255, 255, 6, 0),
)
PORT_NAME = {0x0000: "i2c", 0x0100: "uart1", 0x0201: "uart2", 0x0300: "usb", 0x0400: "spi"}
PROTOCOL_NAME = {0: "ubx", 1: "nmea", 2: "rtcm2", 5: "rtcm3", 6: "spartn"}
SYNC_SOURCE_NAME = {0: "int_osc", 1: "gnss", 2: "extint0", 3: "extint1", 4: "host_int_osc", 5: "host_ext_osc"}
SENSOR = {
    5: ("gyro_z", "deg/s", 2.0**-12), 6: ("wheel_ticks_fl", "", None), 7: ("wheel_ticks_fr", "", None),
    8: ("wheel_ticks_rl", "", None), 9: ("wheel_ticks_rr", "", None), 10: ("speed_ticks", "", None),
    11: ("speed", "m/s", 1e-3), 12: ("gyro_temp", "degC", 1e-2), 13: ("gyro_y", "deg/s", 2.0**-12),
    14: ("gyro_x", "deg/s", 2.0**-12), 16: ("accel_x", "m/s^2", 2.0**-10), 17: ("accel_y", "m/s^2", 2.0**-10),
    18: ("accel_z", "m/s^2", 2.0**-10),
}
MAX_TEXTS = 64

FIX_TYPE = "0 no fix, 1 dead reckoning only, 2 2D, 3 3D, 4 GNSS + dead reckoning, 5 time only"
CARR_SOLN = "carrier phase solution: 0 none, 1 float, 2 fixed"

NAV_POSECEF = np.dtype([("iTOW", "<u4"), ("ecefX", "<i4"), ("ecefY", "<i4"), ("ecefZ", "<i4"), ("pAcc", "<u4")])
NAV_POSLLH = np.dtype([
    ("iTOW", "<u4"), ("lon", "<i4"), ("lat", "<i4"), ("height", "<i4"), ("hMSL", "<i4"),
    ("hAcc", "<u4"), ("vAcc", "<u4"),
])
NAV_STATUS = np.dtype([
    ("iTOW", "<u4"), ("gpsFix", "u1"), ("flags", "u1"), ("fixStat", "u1"), ("flags2", "u1"),
    ("ttff", "<u4"), ("msss", "<u4"),
])
NAV_DOP = np.dtype([
    ("iTOW", "<u4"), ("gDOP", "<u2"), ("pDOP", "<u2"), ("tDOP", "<u2"), ("vDOP", "<u2"),
    ("hDOP", "<u2"), ("nDOP", "<u2"), ("eDOP", "<u2"),
])
NAV_ATT = np.dtype([
    ("iTOW", "<u4"), ("version", "u1"), ("reserved0", "V3"), ("roll", "<i4"), ("pitch", "<i4"),
    ("heading", "<i4"), ("accRoll", "<u4"), ("accPitch", "<u4"), ("accHeading", "<u4"),
])
NAV_SOL = np.dtype([
    ("iTOW", "<u4"), ("fTOW", "<i4"), ("week", "<i2"), ("gpsFix", "u1"), ("flags", "u1"),
    ("ecefX", "<i4"), ("ecefY", "<i4"), ("ecefZ", "<i4"), ("pAcc", "<u4"),
    ("ecefVX", "<i4"), ("ecefVY", "<i4"), ("ecefVZ", "<i4"), ("sAcc", "<u4"),
    ("pDOP", "<u2"), ("reserved1", "u1"), ("numSV", "u1"), ("reserved2", "V4"),
])
NAV_PVT = np.dtype([
    ("iTOW", "<u4"), ("year", "<u2"), ("month", "u1"), ("day", "u1"), ("hour", "u1"), ("min", "u1"),
    ("sec", "u1"), ("valid", "u1"), ("tAcc", "<u4"), ("nano", "<i4"), ("fixType", "u1"),
    ("flags", "u1"), ("flags2", "u1"), ("numSV", "u1"), ("lon", "<i4"), ("lat", "<i4"),
    ("height", "<i4"), ("hMSL", "<i4"), ("hAcc", "<u4"), ("vAcc", "<u4"), ("velN", "<i4"),
    ("velE", "<i4"), ("velD", "<i4"), ("gSpeed", "<i4"), ("headMot", "<i4"), ("sAcc", "<u4"),
    ("headAcc", "<u4"), ("pDOP", "<u2"), ("flags3", "<u2"), ("reserved0", "V4"),
    ("headVeh", "<i4"), ("magDec", "<i2"), ("magAcc", "<u2"),
])
NAV_VELECEF = np.dtype([("iTOW", "<u4"), ("ecefVX", "<i4"), ("ecefVY", "<i4"), ("ecefVZ", "<i4"), ("sAcc", "<u4")])
NAV_VELNED = np.dtype([
    ("iTOW", "<u4"), ("velN", "<i4"), ("velE", "<i4"), ("velD", "<i4"), ("speed", "<u4"),
    ("gSpeed", "<u4"), ("heading", "<i4"), ("sAcc", "<u4"), ("cAcc", "<u4"),
])
NAV_HPPOSECEF = np.dtype([
    ("version", "u1"), ("reserved0", "V3"), ("iTOW", "<u4"), ("ecefX", "<i4"), ("ecefY", "<i4"),
    ("ecefZ", "<i4"), ("ecefXHp", "i1"), ("ecefYHp", "i1"), ("ecefZHp", "i1"), ("flags", "u1"),
    ("pAcc", "<u4"),
])
NAV_HPPOSLLH = np.dtype([
    ("version", "u1"), ("reserved0", "V2"), ("flags", "u1"), ("iTOW", "<u4"), ("lon", "<i4"),
    ("lat", "<i4"), ("height", "<i4"), ("hMSL", "<i4"), ("lonHp", "i1"), ("latHp", "i1"),
    ("heightHp", "i1"), ("hMSLHp", "i1"), ("hAcc", "<u4"), ("vAcc", "<u4"),
])
NAV_TIMEGPS = np.dtype([
    ("iTOW", "<u4"), ("fTOW", "<i4"), ("week", "<i2"), ("leapS", "i1"), ("valid", "u1"), ("tAcc", "<u4"),
])
NAV_TIMEUTC = np.dtype([
    ("iTOW", "<u4"), ("tAcc", "<u4"), ("nano", "<i4"), ("year", "<u2"), ("month", "u1"),
    ("day", "u1"), ("hour", "u1"), ("min", "u1"), ("sec", "u1"), ("valid", "u1"),
])
NAV_CLOCK = np.dtype([("iTOW", "<u4"), ("clkB", "<i4"), ("clkD", "<i4"), ("tAcc", "<u4"), ("fAcc", "<u4")])
NAV_TIMELS = np.dtype([
    ("iTOW", "<u4"), ("version", "u1"), ("reserved0", "V3"), ("srcOfCurrLs", "u1"), ("currLs", "i1"),
    ("srcOfLsChange", "u1"), ("lsChange", "i1"), ("timeToLsEvent", "<i4"), ("dateOfLsGpsWn", "<u2"),
    ("dateOfLsGpsDn", "<u2"), ("reserved1", "V3"), ("valid", "u1"),
])
NAV_RELPOSNED_V1 = np.dtype([
    ("version", "u1"), ("reserved0", "u1"), ("refStationId", "<u2"), ("iTOW", "<u4"),
    ("relPosN", "<i4"), ("relPosE", "<i4"), ("relPosD", "<i4"), ("relPosLength", "<i4"),
    ("relPosHeading", "<i4"), ("reserved1", "V4"), ("relPosHPN", "i1"), ("relPosHPE", "i1"),
    ("relPosHPD", "i1"), ("relPosHPLength", "i1"), ("accN", "<u4"), ("accE", "<u4"), ("accD", "<u4"),
    ("accLength", "<u4"), ("accHeading", "<u4"), ("reserved2", "V4"), ("flags", "<u4"),
])
NAV_RELPOSNED_V0 = np.dtype([
    ("version", "u1"), ("reserved0", "u1"), ("refStationId", "<u2"), ("iTOW", "<u4"),
    ("relPosN", "<i4"), ("relPosE", "<i4"), ("relPosD", "<i4"), ("relPosHPN", "i1"),
    ("relPosHPE", "i1"), ("relPosHPD", "i1"), ("reserved1", "u1"), ("accN", "<u4"), ("accE", "<u4"),
    ("accD", "<u4"), ("flags", "<u4"),
])
NAV_SAT = np.dtype([("iTOW", "<u4"), ("version", "u1"), ("numSvs", "u1"), ("reserved0", "V2")])
NAV_SAT_SV = np.dtype([
    ("gnssId", "u1"), ("svId", "u1"), ("cno", "u1"), ("elev", "i1"), ("azim", "<i2"), ("prRes", "<i2"),
    ("flags", "<u4"),
])
NAV_SIG = np.dtype([("iTOW", "<u4"), ("version", "u1"), ("numSigs", "u1"), ("reserved0", "V2")])
NAV_SIG_SIG = np.dtype([
    ("gnssId", "u1"), ("svId", "u1"), ("sigId", "u1"), ("freqId", "u1"), ("prRes", "<i2"), ("cno", "u1"),
    ("qualityInd", "u1"), ("corrSource", "u1"), ("ionoModel", "u1"), ("sigFlags", "<u2"),
    ("reserved1", "V4"),
])
NAV_EOE = np.dtype([("iTOW", "<u4")])
RXM_RAWX = np.dtype([
    ("rcvTow", "<f8"), ("week", "<u2"), ("leapS", "i1"), ("numMeas", "u1"), ("recStat", "u1"),
    ("version", "u1"), ("reserved0", "V2"),
])
RXM_RAWX_MEAS = np.dtype([
    ("prMes", "<f8"), ("cpMes", "<f8"), ("doMes", "<f4"), ("gnssId", "u1"), ("svId", "u1"),
    ("sigId", "u1"), ("freqId", "u1"), ("locktime", "<u2"), ("cno", "u1"), ("prStdev", "u1"),
    ("cpStdev", "u1"), ("doStdev", "u1"), ("trkStat", "u1"), ("reserved1", "u1"),
])
RXM_SFRBX = np.dtype([
    ("gnssId", "u1"), ("svId", "u1"), ("sigId", "u1"), ("freqId", "u1"), ("numWords", "u1"),
    ("chn", "u1"), ("version", "u1"), ("reserved0", "u1"),
])
RXM_RTCM = np.dtype([
    ("version", "u1"), ("flags", "u1"), ("subType", "<u2"), ("refStation", "<u2"), ("msgType", "<u2"),
])
MON_RF = np.dtype([("version", "u1"), ("nBlocks", "u1"), ("reserved0", "V2")])
MON_RF_BLOCK = np.dtype([
    ("blockId", "u1"), ("flags", "u1"), ("antStatus", "u1"), ("antPower", "u1"), ("postStatus", "<u4"),
    ("reserved1", "V4"), ("noisePerMS", "<u2"), ("agcCnt", "<u2"), ("jamInd", "u1"), ("ofsI", "i1"),
    ("magI", "u1"), ("ofsQ", "i1"), ("magQ", "u1"), ("reserved2", "V3"),
])
MON_HW = np.dtype([
    ("pinSel", "<u4"), ("pinBank", "<u4"), ("pinDir", "<u4"), ("pinVal", "<u4"), ("noisePerMS", "<u2"),
    ("agcCnt", "<u2"), ("aStatus", "u1"), ("aPower", "u1"), ("flags", "u1"), ("reserved0", "u1"),
    ("usedMask", "<u4"), ("VP", "V17"), ("jamInd", "u1"), ("reserved1", "V2"), ("pinIrq", "<u4"),
    ("pullH", "<u4"), ("pullL", "<u4"),
])
TIM_TM2 = np.dtype([
    ("ch", "u1"), ("flags", "u1"), ("count", "<u2"), ("wnR", "<u2"), ("wnF", "<u2"), ("towMsR", "<u4"),
    ("towSubMsR", "<u4"), ("towMsF", "<u4"), ("towSubMsF", "<u4"), ("accEst", "<u4"),
])
TIM_TP = np.dtype([
    ("towMS", "<u4"), ("towSubMS", "<u4"), ("qErr", "<i4"), ("week", "<u2"), ("flags", "u1"),
    ("refInfo", "u1"),
])
STAMP = np.dtype([("year", "<u2"), ("month", "u1"), ("day", "u1"), ("hour", "u1"), ("min", "u1"), ("sec", "u1")])
NAV_ODO = np.dtype([
    ("version", "u1"), ("reserved0", "V3"), ("iTOW", "<u4"), ("distance", "<u4"), ("totalDistance", "<u4"),
    ("distanceStd", "<u4"),
])
NAV_PVAT = np.dtype([
    ("iTOW", "<u4"), ("version", "u1"), ("valid", "u1"), ("utc", STAMP), ("reserved0", "V3"), ("tAcc", "<u4"),
    ("nano", "<i4"), ("fixType", "u1"), ("flags", "u1"), ("flags2", "u1"), ("numSV", "u1"), ("lon", "<i4"),
    ("lat", "<i4"), ("height", "<i4"), ("hMSL", "<i4"), ("hAcc", "<u4"), ("vAcc", "<u4"), ("velN", "<i4"),
    ("velE", "<i4"), ("velD", "<i4"), ("gSpeed", "<i4"), ("sAcc", "<u4"), ("vehRoll", "<i4"),
    ("vehPitch", "<i4"), ("vehHeading", "<i4"), ("motHeading", "<i4"), ("accRoll", "<u2"),
    ("accPitch", "<u2"), ("accHeading", "<u2"), ("magDec", "<i2"), ("magAcc", "<u2"),
    ("errEllipseOrient", "<u2"), ("errEllipseMajor", "<u4"), ("errEllipseMinor", "<u4"),
])
NAV_TIMEGNSS = np.dtype([
    ("iTOW", "<u4"), ("tow", "<u4"), ("fTow", "<i4"), ("week", "<i2"), ("leapS", "i1"), ("valid", "u1"),
    ("tAcc", "<u4"),
])
NAV_TIMEGLO = np.dtype([
    ("iTOW", "<u4"), ("TOD", "<u4"), ("fTOD", "<i4"), ("Nt", "<u2"), ("N4", "u1"), ("valid", "u1"),
    ("tAcc", "<u4"),
])
NAV_NMI = np.dtype([
    ("iTOW", "<u4"), ("version", "u1"), ("reserved0", "V4"), ("gpsNmi", "u1"), ("gpsLs", "u1"),
    ("galNmi", "u1"), ("galLs", "u1"), ("bdsNmi", "u1"), ("bdsLs", "u1"), ("gloNmi", "u1"),
])
NAV_SVINFO = np.dtype([("iTOW", "<u4"), ("numCh", "u1"), ("globalFlags", "u1"), ("reserved0", "V2")])
NAV_SVINFO_CH = np.dtype([
    ("chn", "u1"), ("svid", "u1"), ("flags", "u1"), ("quality", "u1"), ("cno", "u1"), ("elev", "i1"),
    ("azim", "<i2"), ("prRes", "<i4"),
])
NAV_DGPS = np.dtype([
    ("iTOW", "<u4"), ("age", "<i4"), ("baseId", "<i2"), ("baseHealth", "<i2"), ("numCh", "u1"),
    ("status", "u1"), ("reserved0", "V2"),
])
NAV_DGPS_CH = np.dtype([("svid", "u1"), ("flags", "u1"), ("ageC", "<u2"), ("prc", "<f4"), ("prrc", "<f4")])
NAV_SBAS = np.dtype([
    ("iTOW", "<u4"), ("geo", "u1"), ("mode", "u1"), ("sys", "i1"), ("service", "u1"), ("cnt", "u1"),
    ("statusFlags", "u1"), ("reserved0", "V2"),
])
NAV_SBAS_SV = np.dtype([
    ("svid", "u1"), ("flags", "u1"), ("udre", "u1"), ("svSys", "u1"), ("svService", "u1"), ("reserved1", "u1"),
    ("prc", "<i2"), ("reserved2", "V2"), ("ic", "<i2"),
])
NAV_ORB = np.dtype([("iTOW", "<u4"), ("version", "u1"), ("numSv", "u1"), ("reserved0", "V2")])
NAV_ORB_SV = np.dtype([
    ("gnssId", "u1"), ("svId", "u1"), ("svFlag", "u1"), ("eph", "u1"), ("alm", "u1"), ("otherOrb", "u1"),
])
NAV_COV = np.dtype([
    ("iTOW", "<u4"), ("version", "u1"), ("posCovValid", "u1"), ("velCovValid", "u1"), ("reserved0", "V9"),
    ("posCov", "<f4", (6,)), ("velCov", "<f4", (6,)),
])
NAV_GEOFENCE = np.dtype([
    ("iTOW", "<u4"), ("version", "u1"), ("status", "u1"), ("numFences", "u1"), ("combState", "u1"),
])
NAV_GEOFENCE_FENCE = np.dtype([("state", "u1"), ("id", "u1")])
NAV_SVIN = np.dtype([
    ("version", "u1"), ("reserved0", "V3"), ("iTOW", "<u4"), ("dur", "<u4"), ("meanX", "<i4"),
    ("meanY", "<i4"), ("meanZ", "<i4"), ("meanXHP", "i1"), ("meanYHP", "i1"), ("meanZHP", "i1"),
    ("reserved1", "u1"), ("meanAcc", "<u4"), ("obs", "<u4"), ("valid", "u1"), ("active", "u1"),
])
NAV_EELL = np.dtype([
    ("iTOW", "<u4"), ("version", "u1"), ("reserved0", "u1"), ("errEllipseOrient", "<u2"),
    ("errEllipseMajor", "<u4"), ("errEllipseMinor", "<u4"),
])
NAV_SLAS = np.dtype([
    ("iTOW", "<u4"), ("version", "u1"), ("reserved0", "V3"), ("gmsLon", "<i4"), ("gmsLat", "<i4"),
    ("gmsCode", "u1"), ("qzssSvId", "u1"), ("serviceFlags", "u1"), ("cnt", "u1"),
])
NAV_SLAS_SV = np.dtype([("gnssId", "u1"), ("svId", "u1"), ("reserved1", "V4"), ("prc", "<i2")])
NAV_AOPSTATUS = np.dtype([("iTOW", "<u4"), ("aopCfg", "u1"), ("status", "u1")])
NAV_PL = np.dtype([
    ("version", "u1"), ("tmirCoeff", "u1"), ("tmirExp", "i1"), ("plPosValid", "u1"), ("plPosFrame", "u1"),
    ("plVelValid", "u1"), ("plVelFrame", "u1"), ("plTimeValid", "u1"), ("plPosReason", "u1"),
    ("plVelReason", "u1"), ("plTimeReason", "u1"), ("reserved0", "u1"), ("iTOW", "<u4"),
    ("plPos", "<u4", (3,)), ("plVel", "<u4", (3,)), ("plPosHorizOrient", "<u2"), ("plVelHorizOrient", "<u2"),
    ("plTime", "<u4"),
])
RXM_MEASX = np.dtype([
    ("version", "u1"), ("reserved0", "V3"), ("gpsTOW", "<u4"), ("gloTOW", "<u4"), ("bdsTOW", "<u4"),
    ("reserved1", "V4"), ("qzssTOW", "<u4"), ("gpsTOWacc", "<u2"), ("gloTOWacc", "<u2"), ("bdsTOWacc", "<u2"),
    ("reserved2", "V2"), ("qzssTOWacc", "<u2"), ("numSV", "u1"), ("flags", "u1"), ("reserved3", "V8"),
])
RXM_MEASX_SV = np.dtype([
    ("gnssId", "u1"), ("svId", "u1"), ("cNo", "u1"), ("mpathIndic", "u1"), ("dopplerMS", "<i4"),
    ("dopplerHz", "<i4"), ("wholeChips", "<u2"), ("fracChips", "<u2"), ("codePhase", "<u4"),
    ("intCodePhase", "u1"), ("pseuRangeRMSErr", "u1"), ("reserved4", "V2"),
])
RXM_SVSI = np.dtype([("iTOW", "<u4"), ("week", "<i2"), ("numVis", "u1"), ("numSV", "u1")])
RXM_SVSI_SV = np.dtype([("svid", "u1"), ("svFlag", "u1"), ("azim", "<i2"), ("elev", "i1"), ("age", "u1")])
RXM_SPARTN = np.dtype([
    ("version", "u1"), ("flags", "u1"), ("subType", "<u2"), ("reserved0", "V2"), ("msgType", "<u2"),
])
RXM_COR = np.dtype([
    ("version", "u1"), ("ebno", "u1"), ("reserved0", "V2"), ("statusInfo", "<u4"), ("msgType", "<u2"),
    ("msgSubType", "<u2"),
])
RXM_RLM = np.dtype([
    ("version", "u1"), ("type", "u1"), ("svId", "u1"), ("reserved0", "u1"), ("beacon", ">u8"),
    ("message", "u1"), ("params", ">u2"),
])
RXM_IMES = np.dtype([("numTx", "u1"), ("version", "u1"), ("reserved0", "V2")])
RXM_IMES_TX = np.dtype([
    ("reserved1", "u1"), ("txId", "u1"), ("reserved2", "V3"), ("cno", "u1"), ("reserved3", "V2"),
    ("doppler", "<i4"), ("position1_1", "<u4"), ("position1_2", "<u4"), ("position2_1", "<u4"),
    ("lat", "<i4"), ("lon", "<i4"), ("shortIdFrame", "<u4"), ("mediumIdLSB", "<u4"), ("mediumId_2", "<u4"),
])
RXM_PMP_V0 = np.dtype([
    ("version", "u1"), ("reserved0", "V3"), ("timeTag", "<u4"), ("uniqueWord", "<u4", (2,)),
    ("serviceIdentifier", "<u2"), ("spare", "u1"), ("uniqueWordBitErrors", "u1"), ("userData", "V504"),
    ("fecBits", "<u2"), ("ebno", "u1"),
])
RXM_PMP_V1 = np.dtype([
    ("version", "u1"), ("reserved0", "u1"), ("numBytesUserData", "<u2"), ("timeTag", "<u4"),
    ("uniqueWord", "<u4", (2,)), ("serviceIdentifier", "<u2"), ("spare", "u1"), ("uniqueWordBitErrors", "u1"),
    ("fecBits", "<u2"), ("ebno", "u1"), ("reserved1", "u1"),
])
RXM_QZSSL6 = np.dtype([
    ("version", "u1"), ("svId", "u1"), ("cno", "<u2"), ("timeTag", "<u4"), ("groupDelay", "u1"),
    ("bitErrCorr", "u1"), ("chInfo", "<u2"),
])
ACK = np.dtype([("clsID", "u1"), ("msgID", "u1")])
UPD_SOS = np.dtype([("cmd", "u1"), ("reserved0", "V3"), ("response", "u1")])
MON_IO_PORT = np.dtype([
    ("rxBytes", "<u4"), ("txBytes", "<u4"), ("parityErrs", "<u2"), ("framingErrs", "<u2"),
    ("overrunErrs", "<u2"), ("breakCond", "<u2"), ("reserved0", "V4"),
])
MON_VER = np.dtype([("swVersion", "S30"), ("hwVersion", "S10")])
MON_VER_EXT = np.dtype([("extension", "S30")])
MON_MSGPP = np.dtype([("msg", "<u2", (6, 8)), ("skipped", "<u4", (6,))])
MON_RXBUF = np.dtype([("pending", "<u2", (6,)), ("usage", "u1", (6,)), ("peakUsage", "u1", (6,))])
MON_TXBUF = np.dtype([
    ("pending", "<u2", (6,)), ("usage", "u1", (6,)), ("peakUsage", "u1", (6,)), ("tUsage", "u1"),
    ("tPeakUsage", "u1"), ("errors", "u1"),
])
MON_HW2 = np.dtype([
    ("ofsI", "i1"), ("magI", "u1"), ("ofsQ", "i1"), ("magQ", "u1"), ("cfgSource", "u1"), ("reserved0", "V3"),
    ("lowLevCfg", "<u4"), ("reserved1", "V8"), ("postStatus", "<u4"),
])
MON_RXR = np.dtype([("flags", "u1")])
MON_PATCH = np.dtype([("version", "<u2"), ("nEntries", "<u2")])
MON_PATCH_ENTRY = np.dtype([
    ("patchInfo", "<u4"), ("comparatorNumber", "<u4"), ("patchAddress", "<u4"), ("patchData", "<u4"),
])
MON_GNSS = np.dtype([
    ("version", "u1"), ("supported", "u1"), ("defaultGnss", "u1"), ("enabled", "u1"), ("simultaneous", "u1"),
])
MON_SMGR = np.dtype([
    ("version", "u1"), ("reserved0", "V3"), ("iTOW", "<u4"), ("intOsc", "<u2"), ("extOsc", "<u2"),
    ("discSrc", "u1"), ("gnss", "u1"), ("extInt0", "u1"), ("extInt1", "u1"),
])
MON_SPT = np.dtype([("version", "u1"), ("numSensor", "u1"), ("numRes", "u1"), ("reserved0", "u1")])
MON_SPT_SENSOR = np.dtype([("sensorId", "u1"), ("drvVer", "u1"), ("testState", "u1"), ("drvFileName", "u1")])
MON_SPT_RES = np.dtype([
    ("sensorIdRes", "<u2"), ("sensorType", "<u2"), ("resType", "<u2"), ("reserved1", "V2"), ("value", "<i4"),
])
MON_SPAN = np.dtype([("version", "u1"), ("numRfBlocks", "u1"), ("reserved0", "V2")])
MON_SPAN_BLOCK = np.dtype([
    ("spectrum", "u1", (256,)), ("span", "<u4"), ("res", "<u4"), ("center", "<u4"), ("pga", "u1"),
    ("reserved1", "V3"),
])
MON_BATCH = np.dtype([
    ("version", "u1"), ("reserved0", "V3"), ("fillLevel", "<u2"), ("dropsAll", "<u2"), ("dropsSinceMon", "<u2"),
    ("nextMsgCnt", "<u2"),
])
MON_COMMS = np.dtype([
    ("version", "u1"), ("nPorts", "u1"), ("txErrors", "u1"), ("reserved0", "u1"), ("protIds", "u1", (4,)),
])
MON_COMMS_PORT = np.dtype([
    ("portId", "<u2"), ("txPending", "<u2"), ("txBytes", "<u4"), ("txUsage", "u1"), ("txPeakUsage", "u1"),
    ("rxPending", "<u2"), ("rxBytes", "<u4"), ("rxUsage", "u1"), ("rxPeakUsage", "u1"), ("overrunErrs", "<u2"),
    ("msgs", "<u2", (4,)), ("reserved1", "V8"), ("skipped", "<u4"),
])
MON_HW3 = np.dtype([
    ("version", "u1"), ("nPins", "u1"), ("flags", "u1"), ("hwVersion", "S10"), ("reserved0", "V9"),
])
MON_HW3_PIN = np.dtype([
    ("reserved1", "u1"), ("pinId", "u1"), ("pinMask", "<u2"), ("VP", "u1"), ("reserved2", "u1"),
])
MON_SYS = np.dtype([
    ("msgVer", "u1"), ("bootType", "u1"), ("cpuLoad", "u1"), ("cpuLoadMax", "u1"), ("memUsage", "u1"),
    ("memUsageMax", "u1"), ("ioUsage", "u1"), ("ioUsageMax", "u1"), ("runTime", "<u4"), ("noticeCount", "<u2"),
    ("warnCount", "<u2"), ("errorCount", "<u2"), ("tempValue", "i1"),
])
AID_INI = np.dtype([
    ("pos", "<i4", (3,)), ("posAcc", "<u4"), ("tmCfg", "<u2"), ("wnoOrDate", "<u2"), ("towOrTime", "<u4"),
    ("towNs", "<i4"), ("tAccMs", "<u4"), ("tAccNs", "<u4"), ("clkDOrFreq", "<i4"), ("clkDAccOrFreqAcc", "<u4"),
    ("flags", "<u4"),
])
AID_HUI = np.dtype([
    ("health", "<u4"), ("utcA0", "<f8"), ("utcA1", "<f8"), ("utcTOW", "<i4"), ("utcWNT", "<i2"),
    ("utcLS", "<i2"), ("utcWNF", "<i2"), ("utcDN", "<i2"), ("utcLSF", "<i2"), ("utcSpare", "<i2"),
    ("klobA", "<f4", (4,)), ("klobB", "<f4", (4,)), ("flags", "<u4"),
])
AID_ALM = np.dtype([("svid", "<u4"), ("week", "<u4")])
AID_EPH = np.dtype([("svid", "<u4"), ("how", "<u4")])
AID_AOP = np.dtype([("gnssId", "u1"), ("svId", "u1")])
TIM_SVIN = np.dtype([
    ("dur", "<u4"), ("meanX", "<i4"), ("meanY", "<i4"), ("meanZ", "<i4"), ("meanV", "<u4"), ("obs", "<u4"),
    ("valid", "u1"), ("active", "u1"),
])
TIM_VRFY = np.dtype([
    ("itow", "<i4"), ("frac", "<i4"), ("deltaMs", "<i4"), ("deltaNs", "<i4"), ("wno", "<u2"), ("flags", "u1"),
])
TIM_DOSC = np.dtype([("version", "u1"), ("reserved0", "V3"), ("value", "<u4")])
TIM_TOS = np.dtype([
    ("version", "u1"), ("gnssId", "u1"), ("reserved0", "V2"), ("flags", "<u4"), ("utc", STAMP),
    ("utcStandard", "u1"), ("utcOffset", "<i4"), ("utcUncertainty", "<u4"), ("week", "<u4"), ("TOW", "<u4"),
    ("gnssOffset", "<i4"), ("gnssUncertainty", "<u4"), ("intOscOffset", "<i4"), ("intOscUncertainty", "<u4"),
    ("extOscOffset", "<i4"), ("extOscUncertainty", "<u4"),
])
TIM_SMEAS = np.dtype([
    ("version", "u1"), ("numMeas", "u1"), ("reserved0", "V2"), ("iTOW", "<u4"), ("reserved1", "V4"),
])
TIM_SMEAS_MEAS = np.dtype([
    ("sourceId", "u1"), ("flags", "u1"), ("phaseOffsetFrac", "i1"), ("phaseUncFrac", "u1"),
    ("phaseOffset", "<i4"), ("phaseUnc", "<u4"), ("reserved2", "V4"), ("freqOffset", "<i4"), ("freqUnc", "<u4"),
])
TIM_VCOCAL = np.dtype([
    ("type", "u1"), ("version", "u1"), ("oscId", "u1"), ("reserved0", "V3"), ("gainUncertainty", "<u2"),
    ("gainVco", "<i4"),
])
TIM_FCHG = np.dtype([
    ("version", "u1"), ("reserved0", "V3"), ("iTOW", "<u4"), ("intDeltaFreq", "<i4"), ("intDeltaFreqUnc", "<u4"),
    ("intRaw", "<u4"), ("extDeltaFreq", "<i4"), ("extDeltaFreqUnc", "<u4"), ("extRaw", "<u4"),
])
ESF_MEAS = np.dtype([("timeTag", "<u4"), ("flags", "<u2"), ("id", "<u2")])
ESF_MEAS_DATA = np.dtype([("data", "<u4")])
ESF_RAW = np.dtype([("reserved0", "V4")])
ESF_RAW_DATA = np.dtype([("data", "<u4"), ("sTtag", "<u4")])
ESF_STATUS = np.dtype([
    ("iTOW", "<u4"), ("version", "u1"), ("initStatus1", "u1"), ("initStatus2", "u1"), ("reserved0", "V5"),
    ("fusionMode", "u1"), ("reserved1", "V2"), ("numSens", "u1"),
])
ESF_STATUS_SENS = np.dtype([("sensStatus1", "u1"), ("sensStatus2", "u1"), ("freq", "u1"), ("faults", "u1")])
ESF_ALG = np.dtype([
    ("iTOW", "<u4"), ("version", "u1"), ("flags", "u1"), ("error", "u1"), ("reserved0", "u1"), ("yaw", "<u4"),
    ("pitch", "<i2"), ("roll", "<i2"),
])
ESF_INS = np.dtype([
    ("bitfield0", "<u4"), ("reserved0", "V4"), ("iTOW", "<u4"), ("angRate", "<i4", (3,)), ("accel", "<i4", (3,)),
])
HNR_PVT = np.dtype([
    ("iTOW", "<u4"), ("utc", STAMP), ("valid", "u1"), ("nano", "<i4"), ("gpsFix", "u1"), ("flags", "u1"),
    ("reserved0", "V2"), ("lon", "<i4"), ("lat", "<i4"), ("height", "<i4"), ("hMSL", "<i4"), ("gSpeed", "<i4"),
    ("speed", "<i4"), ("headMot", "<i4"), ("headVeh", "<i4"), ("hAcc", "<u4"), ("vAcc", "<u4"), ("sAcc", "<u4"),
    ("headAcc", "<u4"),
])
MGA_FLASH_ACK = np.dtype([
    ("type", "u1"), ("version", "u1"), ("ack", "u1"), ("reserved0", "u1"), ("sequence", "<u2"),
])
MGA_ACK = np.dtype([
    ("type", "u1"), ("version", "u1"), ("infoCode", "u1"), ("msgId", "u1"), ("msgPayloadStart", "<u4"),
])
LOG_INFO = np.dtype([
    ("version", "u1"), ("reserved0", "V3"), ("filestoreCapacity", "<u4"), ("reserved1", "V8"),
    ("currentMaxLogSize", "<u4"), ("currentLogSize", "<u4"), ("entryCount", "<u4"), ("oldest", STAMP),
    ("reserved2", "u1"), ("newest", STAMP), ("reserved3", "u1"), ("status", "u1"),
])
LOG_RETRIEVEPOS = np.dtype([
    ("entryIndex", "<u4"), ("lon", "<i4"), ("lat", "<i4"), ("hMSL", "<i4"), ("hAcc", "<u4"), ("gSpeed", "<u4"),
    ("heading", "<u4"), ("version", "u1"), ("fixType", "u1"), ("utc", STAMP), ("reserved0", "u1"), ("numSV", "u1"),
])
LOG_RETRIEVESTRING = np.dtype([
    ("entryIndex", "<u4"), ("version", "u1"), ("reserved0", "u1"), ("utc", STAMP), ("reserved1", "u1"),
    ("byteCount", "<u2"),
])
LOG_FINDTIME = np.dtype([("version", "u1"), ("type", "u1"), ("reserved0", "V2"), ("entryNumber", "<u4")])
LOG_RETRIEVEPOSEXTRA = np.dtype([
    ("entryIndex", "<u4"), ("version", "u1"), ("reserved0", "u1"), ("utc", STAMP), ("reserved1", "V3"),
    ("distance", "<u4"),
])
LOG_BATCH = np.dtype([
    ("version", "u1"), ("contentValid", "u1"), ("msgCnt", "<u2"), ("iTOW", "<u4"), ("utc", STAMP), ("valid", "u1"),
    ("tAcc", "<u4"), ("fracSec", "<i4"), ("fixType", "u1"), ("flags", "u1"), ("flags2", "u1"), ("numSV", "u1"),
    ("lon", "<i4"), ("lat", "<i4"), ("height", "<i4"), ("hMSL", "<i4"), ("hAcc", "<u4"), ("vAcc", "<u4"),
    ("velN", "<i4"), ("velE", "<i4"), ("velD", "<i4"), ("gSpeed", "<i4"), ("headMot", "<i4"), ("sAcc", "<u4"),
    ("headAcc", "<u4"), ("pDOP", "<u2"), ("reserved0", "V2"), ("distance", "<u4"), ("totalDistance", "<u4"),
    ("distanceStd", "<u4"),
])
SEC_UNIQID_V1 = np.dtype([("version", "u1"), ("reserved0", "V3"), ("uniqueId", "u1", (5,))])
SEC_UNIQID_V2 = np.dtype([("version", "u1"), ("reserved0", "V3"), ("uniqueId", "u1", (6,))])
SEC_SIG_V1 = np.dtype([
    ("version", "u1"), ("reserved0", "V3"), ("jamFlags", "u1"), ("reserved1", "V3"), ("spfFlags", "u1"),
])
SEC_SIG_V2 = np.dtype([("version", "u1"), ("sigSecFlags", "u1"), ("reserved0", "u1"), ("jamNumCentFreqs", "u1")])
SEC_SIG_FREQ = np.dtype([("jamStateCentFreq", "<u4")])
SEC_OSNMA_V2 = np.dtype([
    ("version", "u1"), ("nmaHeader", "u1"), ("osnmaMonitoring", "u1"), ("timSyncReq", "u1"),
    ("timSyncReqDiff", "<i4"), ("reserved0", "V4"), ("dsmAuthentication", "<u4"), ("teslaKey", "<u4"),
    ("generalAndTiming", "<u4"),
])
SEC_OSNMA_SV = np.dtype([("bitfield1", "<u2"), ("svId", "u1"), ("reserved1", "u1")])
SEC_SIGLOG = np.dtype([("version", "u1"), ("numEvents", "u1"), ("reserved0", "V6")])
SEC_SIGLOG_EVENT = np.dtype([
    ("timeElapsed", "<u4"), ("detectionType", "u1"), ("eventType", "u1"), ("reserved1", "V2"),
])


def _bit(x, n):
    return ((x >> n) & 1).astype(bool)


def _bits(x, lo, width):
    mask = (1 << width) - 1
    return ((x >> lo) & mask).astype(np.min_scalar_type(mask))


def _records(u8, offsets, dtype):
    raw = u8[offsets[:, None] + np.arange(dtype.itemsize)]
    return raw.view(dtype).reshape(-1)


def _repeat(m, base, block, count):
    count = np.minimum(count, np.maximum(m.size - base, 0) // block.itemsize).astype(np.int64)
    rows = np.repeat(np.arange(m.n), count)
    slot = np.arange(rows.size) - (np.cumsum(count) - count)[rows]
    at = (m.at + base)[rows] + slot * block.itemsize
    return rows, slot, _records(m.u8, at, block)


def _scan(u8):
    data = u8.tobytes()
    n = len(data)
    weights = np.resize(np.arange(256, dtype=np.uint8), n)
    p1 = np.zeros(n + 1, np.uint8)
    p2 = np.zeros(n + 1, np.uint8)
    np.cumsum(u8, dtype=np.uint8, out=p1[1:])
    np.cumsum(u8 * weights, dtype=np.uint8, out=p2[1:])
    p1, p2 = p1.tobytes(), p2.tobytes()

    keys, offsets, lengths = [], [], []
    i = data.find(SYNC)
    while 0 <= i <= n - 8:
        start = i + 2
        end = i + 6 + (data[i + 4] | data[i + 5] << 8)
        if end + 2 <= n:
            ck_a = (p1[end] - p1[start]) & 0xFF
            ck_b = (end * ck_a - p2[end] + p2[start]) & 0xFF
            if ck_a == data[end] and ck_b == data[end + 1]:
                keys.append(data[i + 2] << 8 | data[i + 3])
                offsets.append(i + 6)
                lengths.append(end - i - 6)
                i = data.find(SYNC, end + 2)
                continue
        i = data.find(SYNC, i + 1)
    return np.array(keys, np.int64), np.array(offsets, np.int64), np.array(lengths, np.int64)


def _timeline(u8, keys, offsets, lengths):
    tow = np.full(keys.size, np.nan)
    for key, at in ITOW_OFFSET.items():
        sel = np.flatnonzero((keys == key) & (lengths >= at + 4))
        tow[sel] = _records(u8, offsets[sel] + at, np.dtype("<u4")) / 1e3
    sel = np.flatnonzero((keys == 0x0215) & (lengths >= 16))
    tow[sel] = _records(u8, offsets[sel], np.dtype("<f8"))
    tow[(tow < 0) | (tow >= WEEK_S)] = np.nan

    timed = np.flatnonzero(np.isfinite(tow))
    if timed.size == 0:
        tip = "frame number (1 frame = 1 second): the log carries no GNSS time of week"
        return np.arange(keys.size, dtype=np.float64), np.full(keys.size, np.nan), tip

    unwrapped = np.full(keys.size, np.nan)
    unwrapped[timed] = np.unwrap(tow[timed], period=WEEK_S)
    latest = np.maximum.accumulate(np.where(np.isfinite(tow), np.arange(keys.size), -1))
    latest[latest < 0] = timed[0]
    stream = unwrapped[latest]
    tip = (
        "seconds since the first GNSS epoch in the log, from each message's GPS time of week; "
        "messages without one take the latest time before them in the stream"
    )
    return stream - unwrapped[timed].min(), np.mod(stream, WEEK_S), tip


def _leap_seconds(u8, keys, offsets, lengths):
    found = []
    for key, size, leap_at, valid_at, valid_bit in (
        (0x0120, 16, 10, 11, 2),
        (0x0215, 16, 10, 12, 0),
        (0x0126, 24, 9, 23, 0),
    ):
        sel = offsets[(keys == key) & (lengths >= size)]
        valid = _bit(u8[sel + valid_at], valid_bit)
        found.append(u8[sel[valid] + leap_at].view(np.int8))
    found = np.concatenate(found)
    return int(np.median(found)) if found.size else DEFAULT_LEAP_S


def _unix(year, month, day, hour, minute, sec, nano, valid):
    year, month, day = (np.asarray(v, np.int64) for v in (year, month, day))
    valid = valid & (year >= 1970) & (month >= 1) & (month <= 12) & (day >= 1) & (day <= 31)
    dates = (year - 1970).astype("datetime64[Y]") + (month - 1).astype("timedelta64[M]")
    days = (dates.astype("datetime64[D]") + (day - 1).astype("timedelta64[D]")).astype(np.int64)
    seconds = days * 86400.0 + hour * 3600.0 + minute * 60.0 + sec + nano * 1e-9
    return np.where(valid, seconds, np.nan)


def _sv_name(key):
    gnss, sv = int(key) >> 16, (int(key) >> 8) & 0xFF
    return f"{GNSS_LETTER.get(gnss, f'X{gnss}_')}{sv:02d}"


def _signal_name(key):
    gnss, sig = int(key) >> 16, int(key) & 0xFF
    return f"{_sv_name(key)}.{SIGNAL_NAME.get((gnss, sig), f'sig{sig}')}"


def _pivot(m, keys, label, columns):
    uniq, inverse = np.unique(keys, return_inverse=True)
    grids = []
    for name, values, dtype, tip in columns:
        grid = np.full((uniq.size, m.n), np.nan, dtype)
        grid[inverse, m.rows] = values
        grids.append((name, grid, tip))
    return [(f"{label(key)}.{name}", grid[k], tip) for k, key in enumerate(uniq) for name, grid, tip in grids]


def _per_row(m, weights=None):
    return np.bincount(m.rows, weights=weights, minlength=m.n)


def _lanes(m, values, dtype=np.float32):
    grid = np.full((int(m.slot.max()) + 1 if m.slot.size else 1, m.n), np.nan, dtype)
    grid[m.slot, m.rows] = values
    return grid


def _nav_posecef(m):
    r = m.r
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("ecef_x [m]", r["ecefX"] * 1e-2, "ECEF X"),
        ("ecef_y [m]", r["ecefY"] * 1e-2, "ECEF Y"),
        ("ecef_z [m]", r["ecefZ"] * 1e-2, "ECEF Z"),
        ("p_acc [m]", r["pAcc"] * 1e-2, "position accuracy estimate"),
    ]


def _nav_posllh(m):
    r = m.r
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("lat [deg]", r["lat"] * 1e-7, "latitude"),
        ("lon [deg]", r["lon"] * 1e-7, "longitude"),
        ("height [m]", r["height"] * 1e-3, "height above the ellipsoid"),
        ("h_msl [m]", r["hMSL"] * 1e-3, "height above mean sea level"),
        ("h_acc [m]", r["hAcc"] * 1e-3, "horizontal accuracy estimate"),
        ("v_acc [m]", r["vAcc"] * 1e-3, "vertical accuracy estimate"),
    ]


def _nav_status(m):
    r = m.r
    flags, fix_stat, flags2 = r["flags"], r["fixStat"], r["flags2"]
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("gps_fix", r["gpsFix"], FIX_TYPE),
        ("gps_fix_ok", _bit(flags, 0), "position and velocity are valid and within the DOP and accuracy masks"),
        ("diff_soln", _bit(flags, 1), "differential corrections were applied"),
        ("wkn_set", _bit(flags, 2), "week number is valid"),
        ("tow_set", _bit(flags, 3), "time of week is valid"),
        ("diff_corr", _bit(fix_stat, 0), "differential corrections are available"),
        ("carr_soln_valid", _bit(fix_stat, 1), "carr_soln is valid"),
        ("map_matching", _bits(fix_stat, 6, 2), "0 none, 1 valid but not used, 2 valid and used, 3 used for dead reckoning"),
        ("psm_state", _bits(flags2, 0, 2), "power save: 0 acquisition, 1 tracking, 2 power optimized tracking, 3 inactive"),
        ("spoof_det_state", _bits(flags2, 3, 2), "0 unknown, 1 no spoofing, 2 spoofing indicated, 3 multiple indications"),
        ("carr_soln", _bits(flags2, 6, 2), CARR_SOLN),
        ("ttff [s]", r["ttff"] * 1e-3, "time to first fix"),
        ("msss [s]", r["msss"] * 1e-3, "time since startup or reset"),
    ]


def _nav_dop(m):
    r = m.r
    out = [("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch")]
    for src, name, what in (
        ("gDOP", "g_dop", "geometric"), ("pDOP", "p_dop", "position"), ("tDOP", "t_dop", "time"),
        ("vDOP", "v_dop", "vertical"), ("hDOP", "h_dop", "horizontal"), ("nDOP", "n_dop", "northing"),
        ("eDOP", "e_dop", "easting"),
    ):
        out.append((name, r[src] * 0.01, f"{what} dilution of precision"))
    return out


def _nav_att(m):
    r = m.r
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("roll [deg]", r["roll"] * 1e-5, "vehicle roll"),
        ("pitch [deg]", r["pitch"] * 1e-5, "vehicle pitch"),
        ("heading [deg]", r["heading"] * 1e-5, "vehicle heading"),
        ("acc_roll [deg]", r["accRoll"] * 1e-5, "roll accuracy estimate"),
        ("acc_pitch [deg]", r["accPitch"] * 1e-5, "pitch accuracy estimate"),
        ("acc_heading [deg]", r["accHeading"] * 1e-5, "heading accuracy estimate"),
    ]


def _nav_sol(m):
    r = m.r
    flags = r["flags"]
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("ftow [ns]", r["fTOW"], "fractional part of the time of week"),
        ("week", r["week"], "GPS week number"),
        ("gps_fix", r["gpsFix"], FIX_TYPE),
        ("gps_fix_ok", _bit(flags, 0), "fix is within the DOP and accuracy masks"),
        ("diff_soln", _bit(flags, 1), "differential corrections were applied"),
        ("wkn_set", _bit(flags, 2), "week number is valid"),
        ("tow_set", _bit(flags, 3), "time of week is valid"),
        ("ecef_x [m]", r["ecefX"] * 1e-2, "ECEF X"),
        ("ecef_y [m]", r["ecefY"] * 1e-2, "ECEF Y"),
        ("ecef_z [m]", r["ecefZ"] * 1e-2, "ECEF Z"),
        ("p_acc [m]", r["pAcc"] * 1e-2, "position accuracy estimate"),
        ("ecef_vx [m/s]", r["ecefVX"] * 1e-2, "ECEF X velocity"),
        ("ecef_vy [m/s]", r["ecefVY"] * 1e-2, "ECEF Y velocity"),
        ("ecef_vz [m/s]", r["ecefVZ"] * 1e-2, "ECEF Z velocity"),
        ("s_acc [m/s]", r["sAcc"] * 1e-2, "speed accuracy estimate"),
        ("p_dop", r["pDOP"] * 0.01, "position dilution of precision"),
        ("num_sv", r["numSV"], "satellites used in the solution"),
    ]


def _nav_pvt(m):
    r = m.r
    valid, flags, flags2, flags3 = r["valid"], r["flags"], r["flags2"], r["flags3"]
    utc_ok = _bit(valid, 0) & _bit(valid, 1)
    utc = _unix(r["year"], r["month"], r["day"], r["hour"], r["min"], r["sec"], r["nano"], utc_ok)
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("utc [s]", utc, "UTC as seconds since the Unix epoch; NaN until date and time are valid"),
        ("valid_date", _bit(valid, 0), "UTC date is valid"),
        ("valid_time", _bit(valid, 1), "UTC time of day is valid"),
        ("fully_resolved", _bit(valid, 2), "UTC time of day is fully resolved, no seconds uncertainty"),
        ("valid_mag", _bit(valid, 3), "magnetic declination is valid"),
        ("t_acc [ns]", r["tAcc"], "time accuracy estimate"),
        ("fix_type", r["fixType"], FIX_TYPE),
        ("gnss_fix_ok", _bit(flags, 0), "fix is within the DOP and accuracy masks"),
        ("diff_soln", _bit(flags, 1), "differential corrections were applied"),
        ("psm_state", _bits(flags, 2, 3), "power save mode state"),
        ("head_veh_valid", _bit(flags, 5), "head_veh is valid"),
        ("carr_soln", _bits(flags, 6, 2), CARR_SOLN),
        ("confirmed_avai", _bit(flags2, 5), "UTC date and time validity confirmation is available"),
        ("confirmed_date", _bit(flags2, 6), "UTC date validity was confirmed"),
        ("confirmed_time", _bit(flags2, 7), "UTC time of day validity was confirmed"),
        ("num_sv", r["numSV"], "satellites used in the solution"),
        ("lat [deg]", r["lat"] * 1e-7, "latitude"),
        ("lon [deg]", r["lon"] * 1e-7, "longitude"),
        ("height [m]", r["height"] * 1e-3, "height above the ellipsoid"),
        ("h_msl [m]", r["hMSL"] * 1e-3, "height above mean sea level"),
        ("h_acc [m]", r["hAcc"] * 1e-3, "horizontal accuracy estimate"),
        ("v_acc [m]", r["vAcc"] * 1e-3, "vertical accuracy estimate"),
        ("vel_n [m/s]", r["velN"] * 1e-3, "NED north velocity"),
        ("vel_e [m/s]", r["velE"] * 1e-3, "NED east velocity"),
        ("vel_d [m/s]", r["velD"] * 1e-3, "NED down velocity"),
        ("g_speed [m/s]", r["gSpeed"] * 1e-3, "2D ground speed"),
        ("head_mot [deg]", r["headMot"] * 1e-5, "2D heading of motion"),
        ("s_acc [m/s]", r["sAcc"] * 1e-3, "speed accuracy estimate"),
        ("head_acc [deg]", r["headAcc"] * 1e-5, "heading accuracy estimate, motion and vehicle"),
        ("p_dop", r["pDOP"] * 0.01, "position dilution of precision"),
        ("invalid_llh", _bit(flags3, 0), "lat, lon, height and h_msl are invalid"),
        ("last_correction_age", _bits(flags3, 1, 4),
         "age of the latest correction: 0 none, 1 <1 s, 2 <2 s, 3 <5 s, 4 <10 s, 5 <15 s, 6 <20 s, "
         "7 <30 s, 8 <45 s, 9 <60 s, 10 <90 s, 11 <120 s, 12 >=120 s"),
        ("head_veh [deg]", r["headVeh"] * 1e-5, "heading of the vehicle; valid when head_veh_valid"),
        ("mag_dec [deg]", r["magDec"] * 1e-2, "magnetic declination"),
        ("mag_acc [deg]", r["magAcc"] * 1e-2, "magnetic declination accuracy"),
    ]


def _nav_velecef(m):
    r = m.r
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("ecef_vx [m/s]", r["ecefVX"] * 1e-2, "ECEF X velocity"),
        ("ecef_vy [m/s]", r["ecefVY"] * 1e-2, "ECEF Y velocity"),
        ("ecef_vz [m/s]", r["ecefVZ"] * 1e-2, "ECEF Z velocity"),
        ("s_acc [m/s]", r["sAcc"] * 1e-2, "speed accuracy estimate"),
    ]


def _nav_velned(m):
    r = m.r
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("vel_n [m/s]", r["velN"] * 1e-2, "north velocity"),
        ("vel_e [m/s]", r["velE"] * 1e-2, "east velocity"),
        ("vel_d [m/s]", r["velD"] * 1e-2, "down velocity"),
        ("speed [m/s]", r["speed"] * 1e-2, "3D speed"),
        ("g_speed [m/s]", r["gSpeed"] * 1e-2, "2D ground speed"),
        ("heading [deg]", r["heading"] * 1e-5, "2D heading of motion"),
        ("s_acc [m/s]", r["sAcc"] * 1e-2, "speed accuracy estimate"),
        ("c_acc [deg]", r["cAcc"] * 1e-5, "heading accuracy estimate"),
    ]


def _nav_hpposecef(m):
    r = m.r
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("ecef_x [m]", (r["ecefX"] + r["ecefXHp"] * 1e-2) * 1e-2, "high-precision ECEF X"),
        ("ecef_y [m]", (r["ecefY"] + r["ecefYHp"] * 1e-2) * 1e-2, "high-precision ECEF Y"),
        ("ecef_z [m]", (r["ecefZ"] + r["ecefZHp"] * 1e-2) * 1e-2, "high-precision ECEF Z"),
        ("p_acc [m]", r["pAcc"] * 1e-4, "position accuracy estimate"),
        ("invalid_ecef", _bit(r["flags"], 0), "the ECEF position is invalid"),
    ]


def _nav_hpposllh(m):
    r = m.r
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("lat [deg]", r["lat"] * 1e-7 + r["latHp"] * 1e-9, "high-precision latitude"),
        ("lon [deg]", r["lon"] * 1e-7 + r["lonHp"] * 1e-9, "high-precision longitude"),
        ("height [m]", r["height"] * 1e-3 + r["heightHp"] * 1e-4, "high-precision height above the ellipsoid"),
        ("h_msl [m]", r["hMSL"] * 1e-3 + r["hMSLHp"] * 1e-4, "high-precision height above mean sea level"),
        ("h_acc [m]", r["hAcc"] * 1e-4, "horizontal accuracy estimate"),
        ("v_acc [m]", r["vAcc"] * 1e-4, "vertical accuracy estimate"),
        ("invalid_llh", _bit(r["flags"], 0), "lat, lon, height and h_msl are invalid"),
    ]


def _nav_timegps(m):
    r = m.r
    valid = r["valid"]
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("ftow [ns]", r["fTOW"], "fractional part of the time of week"),
        ("week", r["week"], "GPS week number"),
        ("leap_s [s]", r["leapS"], "GPS - UTC leap seconds"),
        ("tow_valid", _bit(valid, 0), "time of week is valid"),
        ("week_valid", _bit(valid, 1), "week number is valid"),
        ("leap_s_valid", _bit(valid, 2), "leap seconds are known"),
        ("t_acc [ns]", r["tAcc"], "time accuracy estimate"),
    ]


def _nav_timeutc(m):
    r = m.r
    valid = r["valid"]
    utc = _unix(r["year"], r["month"], r["day"], r["hour"], r["min"], r["sec"], r["nano"], _bit(valid, 2))
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("utc [s]", utc, "UTC as seconds since the Unix epoch; NaN until UTC is valid"),
        ("t_acc [ns]", r["tAcc"], "time accuracy estimate"),
        ("valid_tow", _bit(valid, 0), "time of week is valid"),
        ("valid_wkn", _bit(valid, 1), "week number is valid"),
        ("valid_utc", _bit(valid, 2), "UTC is valid, leap seconds known"),
        ("utc_standard", _bits(valid, 4, 4), "UTC source: 0 unknown, 3 GPS, 5 BeiDou, 6 GLONASS, 7 Galileo, 8 NavIC, 15 unknown"),
    ]


def _nav_clock(m):
    r = m.r
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("clk_b [ns]", r["clkB"], "receiver clock bias"),
        ("clk_d [ns/s]", r["clkD"], "receiver clock drift"),
        ("t_acc [ns]", r["tAcc"], "time accuracy estimate"),
        ("f_acc [ps/s]", r["fAcc"], "frequency accuracy estimate"),
    ]


def _nav_timels(m):
    r = m.r
    return [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("curr_ls [s]", r["currLs"], "current leap seconds since 1980"),
        ("src_of_curr_ls", r["srcOfCurrLs"], "0 firmware default, 1 GPS/GLONASS difference, 2 GPS, 3 SBAS, 4 BeiDou, 5 Galileo, 6 aided, 7 configured, 8 NavIC"),
        ("ls_change [s]", r["lsChange"], "upcoming leap second change"),
        ("src_of_ls_change", r["srcOfLsChange"], "0 none, 2 GPS, 3 SBAS, 4 BeiDou, 5 Galileo, 6 GLONASS, 7 NavIC"),
        ("time_to_ls_event [s]", r["timeToLsEvent"], "time until the leap second change"),
        ("date_of_ls_gps_wn", r["dateOfLsGpsWn"], "GPS week of the leap second change"),
        ("date_of_ls_gps_dn", r["dateOfLsGpsDn"], "GPS day of week of the leap second change"),
        ("valid_curr_ls", _bit(r["valid"], 0), "curr_ls is valid"),
        ("valid_time_to_ls_event", _bit(r["valid"], 1), "time_to_ls_event is valid"),
    ]


def _nav_relposned(m):
    r = m.r
    flags = r["flags"]
    out = [
        ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch"),
        ("ref_station_id", r["refStationId"], "reference station id"),
        ("rel_pos_n [m]", (r["relPosN"] + r["relPosHPN"] * 1e-2) * 1e-2, "north component of the vector from the reference station"),
        ("rel_pos_e [m]", (r["relPosE"] + r["relPosHPE"] * 1e-2) * 1e-2, "east component of the vector from the reference station"),
        ("rel_pos_d [m]", (r["relPosD"] + r["relPosHPD"] * 1e-2) * 1e-2, "down component of the vector from the reference station"),
    ]
    if "relPosLength" in r.dtype.names:
        out += [
            ("rel_pos_length [m]", (r["relPosLength"] + r["relPosHPLength"] * 1e-2) * 1e-2, "length of the relative position vector"),
            ("rel_pos_heading [deg]", r["relPosHeading"] * 1e-5, "heading of the relative position vector"),
        ]
    out += [
        ("acc_n [m]", r["accN"] * 1e-4, "north accuracy estimate"),
        ("acc_e [m]", r["accE"] * 1e-4, "east accuracy estimate"),
        ("acc_d [m]", r["accD"] * 1e-4, "down accuracy estimate"),
    ]
    if "accLength" in r.dtype.names:
        out += [
            ("acc_length [m]", r["accLength"] * 1e-4, "length accuracy estimate"),
            ("acc_heading [deg]", r["accHeading"] * 1e-5, "heading accuracy estimate"),
        ]
    out += [
        ("gnss_fix_ok", _bit(flags, 0), "a valid fix"),
        ("diff_soln", _bit(flags, 1), "differential corrections were applied"),
        ("rel_pos_valid", _bit(flags, 2), "the relative position components are valid"),
        ("carr_soln", _bits(flags, 3, 2), CARR_SOLN),
        ("is_moving", _bit(flags, 5), "the receiver is in moving base mode"),
        ("ref_pos_miss", _bit(flags, 6), "extrapolated reference position was used"),
        ("ref_obs_miss", _bit(flags, 7), "extrapolated reference observations were used"),
    ]
    if "relPosLength" in r.dtype.names:
        out += [
            ("rel_pos_heading_valid", _bit(flags, 8), "rel_pos_heading is valid"),
            ("rel_pos_normalized", _bit(flags, 9), "the relative position components are normalized"),
        ]
    return out


def _nav_sat(m):
    b = m.b
    flags = b["flags"]
    elev = b["elev"].astype(np.float32)
    known = np.abs(elev) <= 90
    used = _bit(flags, 3)
    cno = b["cno"].astype(np.float64)
    num_used = _per_row(m, used)
    with np.errstate(invalid="ignore", divide="ignore"):
        cno_used = _per_row(m, cno * used) / num_used
    keys = b["gnssId"].astype(np.int64) << 16 | b["svId"].astype(np.int64) << 8
    f4 = np.float32
    return [
        ("itow [ms]", m.r["iTOW"], "GPS time of week of the navigation epoch"),
        ("num_svs", m.r["numSvs"], "satellites listed"),
        ("num_used", num_used.astype(np.uint8), "satellites used in the navigation solution"),
        ("cno_mean_used [dBHz]", cno_used, "mean carrier-to-noise ratio of the satellites used"),
    ] + _pivot(m, keys, _sv_name, [
        ("cno [dBHz]", b["cno"], f4, "carrier-to-noise ratio"),
        ("elev [deg]", np.where(known, elev, np.nan), f4, "elevation; NaN when unknown"),
        ("azim [deg]", np.where(known, b["azim"], np.nan), f4, "azimuth; NaN when unknown"),
        ("pr_res [m]", b["prRes"] * 0.1, f4, "pseudorange residual"),
        ("quality", _bits(flags, 0, 3), f4, "0 no signal, 1 searching, 2 acquired, 3 unusable, 4 code locked, 5-7 code and carrier locked"),
        ("used", used, f4, "used in the navigation solution"),
        ("health", _bits(flags, 4, 2), f4, "0 unknown, 1 healthy, 2 unhealthy"),
        ("diff_corr", _bit(flags, 6), f4, "differential corrections are available"),
        ("orbit_source", _bits(flags, 8, 3), f4, "0 none, 1 ephemeris, 2 almanac, 3 AssistNow Offline, 4 AssistNow Autonomous, 5-7 other"),
    ])


def _nav_sig(m):
    b = m.b
    sig_flags = b["sigFlags"]
    used = _bit(sig_flags, 3)
    keys = b["gnssId"].astype(np.int64) << 16 | b["svId"].astype(np.int64) << 8 | b["sigId"]
    f4 = np.float32
    return [
        ("itow [ms]", m.r["iTOW"], "GPS time of week of the navigation epoch"),
        ("num_sigs", m.r["numSigs"], "signals listed"),
        ("num_used", _per_row(m, used).astype(np.uint8), "signals whose pseudorange is used"),
    ] + _pivot(m, keys, _signal_name, [
        ("cno [dBHz]", b["cno"], f4, "carrier-to-noise ratio"),
        ("pr_res [m]", b["prRes"] * 0.1, f4, "pseudorange residual"),
        ("quality", b["qualityInd"], f4, "0 no signal, 1 searching, 2 acquired, 3 unusable, 4 code locked, 5-7 code and carrier locked"),
        ("used", used, f4, "pseudorange used in the navigation solution"),
        ("cr_used", _bit(sig_flags, 4), f4, "carrier range used in the navigation solution"),
        ("do_used", _bit(sig_flags, 5), f4, "range rate (Doppler) used in the navigation solution"),
        ("health", _bits(sig_flags, 0, 2), f4, "0 unknown, 1 healthy, 2 unhealthy"),
        ("corr_source", b["corrSource"], f4, "0 none, 1 SBAS, 2 BeiDou, 3 RTCM2, 4 RTCM3 OSR, 5 RTCM3 SSR, 6 QZSS SLAS, 7 SPARTN, 8 CLAS"),
        ("iono_model", b["ionoModel"], f4, "0 none, 1 Klobuchar GPS, 2 SBAS, 3 Klobuchar BeiDou, 8 dual frequency"),
    ])


def _nav_eoe(m):
    return [("itow [ms]", m.r["iTOW"], "GPS time of week of the epoch that just ended")]


def _rxm_rawx(m):
    r, b = m.r, m.b
    trk = b["trkStat"]
    keys = b["gnssId"].astype(np.int64) << 16 | b["svId"].astype(np.int64) << 8 | b["sigId"]
    f4, f8 = np.float32, np.float64
    return [
        ("rcv_tow [s]", r["rcvTow"], "receiver time of week of the measurements"),
        ("week", r["week"], "GPS week number"),
        ("leap_s [s]", r["leapS"], "GPS - UTC leap seconds"),
        ("num_meas", r["numMeas"], "measurements in this epoch"),
        ("leap_sec_valid", _bit(r["recStat"], 0), "leap seconds are known"),
        ("clk_reset", _bit(r["recStat"], 1), "the receiver clock was reset; carrier phase may jump"),
    ] + _pivot(m, keys, _signal_name, [
        ("pr [m]", np.where(_bit(trk, 0), b["prMes"], np.nan), f8, "pseudorange; NaN when not valid"),
        ("cp [cycles]", np.where(_bit(trk, 1), b["cpMes"], np.nan), f8, "carrier phase; NaN when not valid"),
        ("doppler [Hz]", b["doMes"], f4, "Doppler, positive for approaching satellites"),
        ("cno [dBHz]", b["cno"], f4, "carrier-to-noise ratio"),
        ("locktime [s]", b["locktime"] * 1e-3, f4, "carrier phase lock time, saturates at 64.5 s"),
        ("pr_std [m]", 0.01 * np.exp2(b["prStdev"] & 0x0F), f4, "pseudorange standard deviation"),
        ("cp_std [cycles]", 0.004 * (b["cpStdev"] & 0x0F), f4, "carrier phase standard deviation"),
        ("do_std [Hz]", 0.002 * np.exp2(b["doStdev"] & 0x0F), f4, "Doppler standard deviation"),
        ("trk_stat", trk, f4, "bit 0 pr valid, bit 1 cp valid, bit 2 half cycle resolved, bit 3 half cycle subtracted"),
    ])


def _rxm_sfrbx(m):
    r = m.r
    return [
        ("gnss_id", r["gnssId"], "0 GPS, 1 SBAS, 2 Galileo, 3 BeiDou, 5 QZSS, 6 GLONASS, 7 NavIC"),
        ("sv_id", r["svId"], "satellite of the decoded subframe"),
        ("sig_id", r["sigId"], "signal identifier"),
        ("freq_id", r["freqId"], "GLONASS frequency slot + 7"),
        ("num_words", r["numWords"], "data words in the subframe"),
        ("chn", r["chn"], "tracking channel"),
    ]


def _rxm_rtcm(m):
    r = m.r
    flags = r["flags"]
    return [
        ("msg_type", r["msgType"], "RTCM message type, e.g. 1005, 1077, 1230"),
        ("sub_type", r["subType"], "message subtype for type 4072"),
        ("ref_station", r["refStation"], "reference station id"),
        ("crc_failed", _bit(flags, 0), "the RTCM message failed its CRC check"),
        ("msg_used", _bits(flags, 1, 2), "0 unknown, 1 not used, 2 used"),
    ]


def _mon_rf(m):
    b = m.b
    return [
        ("block_id", _lanes(m, b["blockId"]), "RF block: 0 L1 band, 1 L2 or L5 band"),
        ("jamming_state", _lanes(m, _bits(b["flags"], 0, 2)), "0 unknown or disabled, 1 ok, 2 warning, 3 critical"),
        ("ant_status", _lanes(m, b["antStatus"]), "antenna supervisor: 0 init, 1 unknown, 2 ok, 3 short, 4 open"),
        ("ant_power", _lanes(m, b["antPower"]), "antenna power: 0 off, 1 on, 2 unknown"),
        ("post_status", _lanes(m, b["postStatus"]), "power-on self test status"),
        ("noise_per_ms", _lanes(m, b["noisePerMS"]), "noise level measured by the GNSS core"),
        ("agc [%]", _lanes(m, b["agcCnt"] * (100.0 / 8191.0)), "automatic gain control monitor, share of full scale"),
        ("jam_ind", _lanes(m, b["jamInd"]), "CW jamming indicator: 0 no CW jamming, 255 strong CW jamming"),
        ("ofs_i", _lanes(m, b["ofsI"]), "imbalance of the I-part of the complex signal"),
        ("mag_i", _lanes(m, b["magI"]), "magnitude of the I-part of the complex signal"),
        ("ofs_q", _lanes(m, b["ofsQ"]), "imbalance of the Q-part of the complex signal"),
        ("mag_q", _lanes(m, b["magQ"]), "magnitude of the Q-part of the complex signal"),
    ]


def _mon_hw(m):
    r = m.r
    flags = r["flags"]
    return [
        ("noise_per_ms", r["noisePerMS"], "noise level measured by the GNSS core"),
        ("agc [%]", r["agcCnt"] * (100.0 / 8191.0), "automatic gain control monitor, share of full scale"),
        ("a_status", r["aStatus"], "antenna supervisor: 0 init, 1 unknown, 2 ok, 3 short, 4 open"),
        ("a_power", r["aPower"], "antenna power: 0 off, 1 on, 2 unknown"),
        ("rtc_calib", _bit(flags, 0), "the RTC is calibrated"),
        ("safe_boot", _bit(flags, 1), "the receiver is in safe boot mode"),
        ("jamming_state", _bits(flags, 2, 2), "0 unknown or disabled, 1 ok, 2 warning, 3 critical"),
        ("xtal_absent", _bit(flags, 4), "the RTC crystal is absent"),
        ("jam_ind", r["jamInd"], "CW jamming indicator: 0 no CW jamming, 255 strong CW jamming"),
    ]


def _tim_tm2(m):
    r = m.r
    flags = r["flags"]
    time_base = _bits(flags, 3, 2)
    time_valid = _bit(flags, 6)
    new_rising, new_falling = _bit(flags, 7), _bit(flags, 2)
    tow_r = r["towMsR"] * 1e-3 + r["towSubMsR"] * 1e-9
    tow_f = r["towMsF"] * 1e-3 + r["towSubMsF"] * 1e-9
    utc_base = time_base == 2
    to_unix = np.where(utc_base, 0.0, -float(m.leap))
    unix_r = GPS_EPOCH_UNIX + r["wnR"] * WEEK_S + tow_r + to_unix
    unix_f = GPS_EPOCH_UNIX + r["wnF"] * WEEK_S + tow_f + to_unix
    edge = np.where(new_rising, tow_r, np.where(new_falling, tow_f, np.nan)) + np.where(utc_base, float(m.leap), 0.0)
    with np.errstate(invalid="ignore"):
        lag = np.mod(m.tow - edge + WEEK_S / 2, WEEK_S) - WEEK_S / 2
    exact = time_valid & np.isfinite(lag)
    return [
        ("rtc", np.where(exact, m.t - np.where(exact, lag, 0.0), m.t),
         "time of the new edge on the log clock (rising preferred); message arrival when the edge time is not valid"),
        ("count", r["count"], "rising edge counter"),
        ("ch", r["ch"], "time mark channel"),
        ("new_rising", new_rising, "a new rising edge was detected"),
        ("new_falling", new_falling, "a new falling edge was detected"),
        ("mode", _bit(flags, 0), "0 single, 1 running"),
        ("run", _bit(flags, 1), "0 armed, 1 stopped"),
        ("time_base", time_base, "0 receiver time, 1 GNSS time, 2 UTC"),
        ("utc_avail", _bit(flags, 5), "UTC is available"),
        ("time_valid", time_valid, "the edge times are valid"),
        ("rising_week", r["wnR"], "week number of the last rising edge, in time_base"),
        ("rising_tow [s]", tow_r, "time of week of the last rising edge, in time_base"),
        ("falling_week", r["wnF"], "week number of the last falling edge, in time_base"),
        ("falling_tow [s]", tow_f, "time of week of the last falling edge, in time_base"),
        ("rising_unix [s]", np.where(time_valid, unix_r, np.nan), "last rising edge as UTC seconds since the Unix epoch"),
        ("falling_unix [s]", np.where(time_valid, unix_f, np.nan), "last falling edge as UTC seconds since the Unix epoch"),
        ("acc_est [ns]", r["accEst"], "accuracy estimate of the edge times"),
    ]


def _tim_tp(m):
    r = m.r
    flags, ref = r["flags"], r["refInfo"]
    return [
        ("tow [s]", r["towMS"] * 1e-3 + r["towSubMS"] * (1e-3 / 2**32), "time of week of the next time pulse"),
        ("week", r["week"], "week number of the next time pulse"),
        ("q_err [ps]", r["qErr"], "quantization error of the time pulse"),
        ("time_base", _bit(flags, 0), "0 GNSS time, 1 UTC"),
        ("utc_avail", _bit(flags, 1), "UTC is available"),
        ("raim", _bits(flags, 2, 2), "0 not available, 1 not active, 2 active"),
        ("q_err_invalid", _bit(flags, 4), "q_err is not valid"),
        ("time_ref_gnss", _bits(ref, 0, 4), "GNSS of the time reference: 0 GPS, 1 GLONASS, 2 BeiDou, 3 Galileo, 4 NavIC, 15 unknown"),
        ("utc_standard", _bits(ref, 4, 4), "UTC standard of the time reference"),
    ]


def _itow(r):
    return ("itow [ms]", r["iTOW"], "GPS time of week of the navigation epoch")


def _utc(stamp, nano, valid):
    return _unix(
        stamp["year"], stamp["month"], stamp["day"], stamp["hour"], stamp["min"], stamp["sec"], nano, valid,
    )


def _bit_fields(x, spec):
    return [(name, _bit(x, lo) if width == 1 else _bits(x, lo, width), tip) for lo, width, name, tip in spec]


def _signed(x, width):
    sign = 1 << (width - 1)
    return ((x.astype(np.int64) & ((1 << width) - 1)) ^ sign) - sign


def _sv_keys(b):
    return b["gnssId"].astype(np.int64) << 16 | b["svId"].astype(np.int64) << 8


def _legacy_sv_keys(svid):
    svid = svid.astype(np.int64)
    keys = 0xFF << 16 | svid << 8
    for first, last, gnss, shift in LEGACY_SV_RANGES:
        hit = (svid >= first) & (svid <= last)
        keys[hit] = gnss << 16 | (svid[hit] - shift) << 8
    return keys


def _text_fields(n, rows, texts):
    found = {}
    for row, text in zip(rows, texts):
        text = "".join(c if c.isprintable() else " " for c in text.split("\0")[0])
        text = text.replace("[", "(").replace("]", ")").strip()
        if text:
            found.setdefault(text, []).append(row)
    out = []
    for text, hits in list(found.items())[:MAX_TEXTS]:
        sent = np.zeros(n, bool)
        sent[hits] = True
        out.append((f"text.{text}", sent, "1 where the receiver sent this text"))
    return out


def _sensor_fields(n, rows, data):
    kinds = _bits(data, 24, 6)
    out = []
    for kind in np.unique(kinds[kinds > 0]):
        name, unit, scale = SENSOR.get(int(kind), (f"type{kind}", "", 1))
        sel = kinds == kind
        if scale is None:
            values = (data[sel] & 0x7FFFFF) * np.where(_bit(data[sel], 23), -1.0, 1.0)
        else:
            values = _signed(data[sel], 24) * scale
        series = np.full(n, np.nan)
        series[rows[sel]] = values
        out.append((f"{name} [{unit}]" if unit else name, series, "sensor measurement; ticks are negative when moving backward"))
    return out


def _tag_clock(tag, t):
    tag = np.unwrap(tag.astype(np.float64), period=2.0**32)
    if tag.size < 3 or t[-1] == t[0]:
        return t
    step = np.diff(tag)
    if step.max() <= 0 or -step.min() > step.max():
        return t
    slope, offset = np.polyfit(tag - tag[0], t, 1)
    return slope * (tag - tag[0]) + offset if slope > 0 else t


def _nav_odo(m):
    r = m.r
    return [
        _itow(r),
        ("distance [m]", r["distance"], "ground distance since the last reset"),
        ("total_distance [m]", r["totalDistance"], "total cumulative ground distance"),
        ("distance_std [m]", r["distanceStd"], "ground distance accuracy, 1 sigma"),
    ]


def _nav_pvat(m):
    r = m.r
    valid, flags, flags2 = r["valid"], r["flags"], r["flags2"]
    return [
        _itow(r),
        ("utc [s]", _utc(r["utc"], r["nano"], _bit(valid, 0) & _bit(valid, 1)), "UTC as seconds since the Unix epoch; NaN until date and time are valid"),
        ("valid_date", _bit(valid, 0), "UTC date is valid"),
        ("valid_time", _bit(valid, 1), "UTC time of day is valid"),
        ("fully_resolved", _bit(valid, 2), "UTC time of day is fully resolved, no seconds uncertainty"),
        ("valid_mag", _bit(valid, 3), "magnetic declination is valid"),
        ("t_acc [ns]", r["tAcc"], "time accuracy estimate"),
        ("fix_type", r["fixType"], FIX_TYPE),
        ("gnss_fix_ok", _bit(flags, 0), "fix is within the DOP and accuracy masks"),
        ("diff_soln", _bit(flags, 1), "differential corrections were applied"),
        ("veh_roll_valid", _bit(flags, 3), "veh_roll is valid"),
        ("veh_pitch_valid", _bit(flags, 4), "veh_pitch is valid"),
        ("veh_heading_valid", _bit(flags, 5), "veh_heading is valid"),
        ("carr_soln", _bits(flags, 6, 2), CARR_SOLN),
        ("confirmed_avai", _bit(flags2, 5), "UTC date and time validity confirmation is available"),
        ("confirmed_date", _bit(flags2, 6), "UTC date validity was confirmed"),
        ("confirmed_time", _bit(flags2, 7), "UTC time of day validity was confirmed"),
        ("num_sv", r["numSV"], "satellites used in the solution"),
        ("lat [deg]", r["lat"] * 1e-7, "latitude"),
        ("lon [deg]", r["lon"] * 1e-7, "longitude"),
        ("height [m]", r["height"] * 1e-3, "height above the ellipsoid"),
        ("h_msl [m]", r["hMSL"] * 1e-3, "height above mean sea level"),
        ("h_acc [m]", r["hAcc"] * 1e-3, "horizontal accuracy estimate"),
        ("v_acc [m]", r["vAcc"] * 1e-3, "vertical accuracy estimate"),
        ("vel_n [m/s]", r["velN"] * 1e-3, "NED north velocity"),
        ("vel_e [m/s]", r["velE"] * 1e-3, "NED east velocity"),
        ("vel_d [m/s]", r["velD"] * 1e-3, "NED down velocity"),
        ("g_speed [m/s]", r["gSpeed"] * 1e-3, "2D ground speed"),
        ("s_acc [m/s]", r["sAcc"] * 1e-3, "speed accuracy estimate"),
        ("veh_roll [deg]", r["vehRoll"] * 1e-5, "vehicle roll"),
        ("veh_pitch [deg]", r["vehPitch"] * 1e-5, "vehicle pitch"),
        ("veh_heading [deg]", r["vehHeading"] * 1e-5, "vehicle heading"),
        ("mot_heading [deg]", r["motHeading"] * 1e-5, "heading of motion"),
        ("acc_roll [deg]", r["accRoll"] * 1e-2, "roll accuracy estimate"),
        ("acc_pitch [deg]", r["accPitch"] * 1e-2, "pitch accuracy estimate"),
        ("acc_heading [deg]", r["accHeading"] * 1e-2, "heading accuracy estimate"),
        ("mag_dec [deg]", r["magDec"] * 1e-2, "magnetic declination"),
        ("mag_acc [deg]", r["magAcc"] * 1e-2, "magnetic declination accuracy"),
    ] + _error_ellipse(r)


def _error_ellipse(r):
    return [
        ("err_ellipse_orient [deg]", r["errEllipseOrient"] * 1e-2, "orientation of the semi-major axis from true north"),
        ("err_ellipse_major [m]", r["errEllipseMajor"] * 1e-3, "semi-major axis of the position error ellipse"),
        ("err_ellipse_minor [m]", r["errEllipseMinor"] * 1e-3, "semi-minor axis of the position error ellipse"),
    ]


def _nav_eell(m):
    return [_itow(m.r)] + _error_ellipse(m.r)


def _nav_timegnss(m):
    r = m.r
    valid = r["valid"]
    return [
        _itow(r),
        ("tow [s]", r["tow"] + r["fTow"] * 1e-9, "time of week in the system time of this GNSS"),
        ("week", r["week"], "week number in the system time of this GNSS"),
        ("leap_s [s]", r["leapS"], "system time - UTC leap seconds"),
        ("tow_valid", _bit(valid, 0), "time of week is valid"),
        ("week_valid", _bit(valid, 1), "week number is valid"),
        ("leap_s_valid", _bit(valid, 2), "leap seconds are known"),
        ("t_acc [ns]", r["tAcc"], "time accuracy estimate"),
    ]


def _nav_timeglo(m):
    r = m.r
    valid = r["valid"]
    return [
        _itow(r),
        ("tod [s]", r["TOD"] + r["fTOD"] * 1e-9, "GLONASS time of day"),
        ("nt [days]", r["Nt"], "day within the four-year interval, 1 to 1461"),
        ("n4", r["N4"], "four-year interval number, 1 is 1996"),
        ("tod_valid", _bit(valid, 0), "time of day is valid"),
        ("date_valid", _bit(valid, 1), "nt and n4 are valid"),
        ("t_acc [ns]", r["tAcc"], "time accuracy estimate"),
    ]


def _nav_nmi(m):
    r = m.r
    out = [_itow(r)]
    for gnss in ("gps", "gal", "bds", "glo"):
        out += _bit_fields(r[f"{gnss}Nmi"], (
            (0, 1, f"{gnss}.wno_checked", "week number check was performed"),
            (1, 1, f"{gnss}.wno_invalid", "week number is invalid"),
        ))
        if gnss == "gps":
            out += _bit_fields(r["gpsNmi"], (
                (2, 1, "gps.utco_ref_checked", "UTC offset reference time check was performed"),
                (3, 1, "gps.utco_ref_invalid", "UTC offset reference time is invalid"),
            ))
        if gnss != "glo":
            out += _bit_fields(r[f"{gnss}Ls"], (
                (0, 1, f"{gnss}.ls_val", "leap second value is out of range"),
                (1, 1, f"{gnss}.dn_range", "day number is out of range"),
                (2, 1, f"{gnss}.tot_range", "data reference time of week is out of range"),
                (3, 1, f"{gnss}.ls_event", "unexpected leap second event"),
                (4, 1, f"{gnss}.rec_now", "data was received this epoch"),
            ))
    return out


def _nav_svinfo(m):
    r, b = m.r, m.b
    flags = b["flags"]
    f4 = np.float32
    return [
        _itow(r),
        ("num_ch", r["numCh"], "channels listed"),
        ("num_used", _per_row(m, _bit(flags, 0)).astype(np.uint8), "satellites used in the navigation solution"),
        ("chip_gen", _bits(r["globalFlags"], 0, 3), "0 Antaris, 1 u-blox 5, 2 u-blox 6, 3 u-blox 7, 4 u-blox 8"),
    ] + _pivot(m, _legacy_sv_keys(b["svid"]), _sv_name, [
        ("chn", b["chn"], f4, "channel number, 255 when not assigned to a channel"),
        ("cno [dBHz]", b["cno"], f4, "carrier-to-noise ratio"),
        ("elev [deg]", b["elev"], f4, "elevation"),
        ("azim [deg]", b["azim"], f4, "azimuth"),
        ("pr_res [m]", b["prRes"] * 1e-2, f4, "pseudorange residual"),
        ("quality", _bits(b["quality"], 0, 4), f4, "0 no signal, 1 searching, 2 acquired, 3 unusable, 4 code locked, 5-7 code and carrier locked"),
        ("used", _bit(flags, 0), f4, "used in the navigation solution"),
        ("diff_corr", _bit(flags, 1), f4, "differential corrections are available"),
        ("orbit_avail", _bit(flags, 2), f4, "orbit information is available"),
        ("orbit_eph", _bit(flags, 3), f4, "orbit information is ephemeris"),
        ("unhealthy", _bit(flags, 4), f4, "satellite is unhealthy"),
        ("orbit_alm", _bit(flags, 5), f4, "orbit information is almanac plus"),
        ("orbit_aop", _bit(flags, 6), f4, "orbit information is AssistNow Autonomous"),
        ("smoothed", _bit(flags, 7), f4, "carrier smoothed pseudorange used"),
    ])


def _nav_dgps(m):
    r, b = m.r, m.b
    f4 = np.float32
    return [
        _itow(r),
        ("age [s]", r["age"] * 1e-3, "age of the newest correction data"),
        ("base_id", r["baseId"], "DGPS base station id"),
        ("base_health", r["baseHealth"], "DGPS base station health"),
        ("num_ch", r["numCh"], "channels with correction data"),
        ("status", r["status"], "0 none, 1 pseudorange and pseudorange rate correction"),
    ] + _pivot(m, _legacy_sv_keys(b["svid"]), _sv_name, [
        ("channel", _bits(b["flags"], 0, 4), f4, "channel number, 15 for higher channels"),
        ("used", _bit(b["flags"], 4), f4, "DGPS is used for this satellite"),
        ("age [s]", b["ageC"] * 1e-3, f4, "age of the latest correction"),
        ("prc [m]", b["prc"], f4, "pseudorange correction"),
        ("prrc [m/s]", b["prrc"], f4, "pseudorange rate correction"),
    ])


def _nav_sbas(m):
    r, b = m.r, m.b
    f4 = np.float32
    return [
        _itow(r),
        ("geo", r["geo"], "PRN of the GEO whose correction and integrity data is used"),
        ("mode", r["mode"], "0 disabled, 1 enabled integrity, 3 enabled test mode"),
        ("sys", r["sys"], "-1 unknown, 0 WAAS, 1 EGNOS, 2 MSAS, 3 GAGAN, 16 GPS"),
        ("ranging", _bit(r["service"], 0), "GEO may be used as ranging source"),
        ("corrections", _bit(r["service"], 1), "GEO is providing correction data"),
        ("integrity", _bit(r["service"], 2), "GEO is providing integrity"),
        ("testmode", _bit(r["service"], 3), "GEO is in test mode"),
        ("bad", _bit(r["service"], 4), "problem with signal or broadcast data indicated"),
        ("cnt", r["cnt"], "satellites listed"),
        ("integrity_used", _bits(r["statusFlags"], 0, 2), "0 unknown, 1 not available or not enabled, 2 only satellites with integrity are used"),
    ] + _pivot(m, _legacy_sv_keys(b["svid"]), _sv_name, [
        ("udre", b["udre"], f4, "monitoring status"),
        ("sv_sys", b["svSys"].view(np.int8), f4, "SBAS system, same values as sys"),
        ("sv_service", b["svService"], f4, "bit 0 ranging, bit 1 corrections, bit 2 integrity, bit 3 test mode, bit 4 bad"),
        ("prc [m]", b["prc"] * 1e-2, f4, "pseudorange correction"),
        ("ic [m]", b["ic"] * 1e-2, f4, "ionosphere correction"),
    ])


def _nav_orb(m):
    b = m.b
    f4 = np.float32
    source = "0 not available, 1 GNSS transmission, 2 external aiding, 3-7 other"
    usability = "31 unknown, 30 more than 30 days, 1-29 usable for up to that many days, 0 unusable"
    return [
        _itow(m.r),
        ("num_sv", m.r["numSv"], "satellites in the orbit database"),
    ] + _pivot(m, _sv_keys(b), _sv_name, [
        ("health", _bits(b["svFlag"], 0, 2), f4, "0 unknown, 1 healthy, 2 not healthy"),
        ("visibility", _bits(b["svFlag"], 2, 2), f4, "0 unknown, 1 below horizon, 2 above horizon, 3 above elevation mask"),
        ("eph_usability", _bits(b["eph"], 0, 5), f4, "31 unknown, 30 more than 450 min, 1-29 usable for up to that many 15 min, 0 unusable"),
        ("eph_source", _bits(b["eph"], 5, 3), f4, source),
        ("alm_usability", _bits(b["alm"], 0, 5), f4, usability),
        ("alm_source", _bits(b["alm"], 5, 3), f4, source),
        ("other_usability", _bits(b["otherOrb"], 0, 5), f4, usability),
        ("other_type", _bits(b["otherOrb"], 5, 3), f4, "0 none, 1 AssistNow Offline, 2 AssistNow Autonomous, 3-7 other"),
    ])


def _nav_cov(m):
    r = m.r
    out = [
        _itow(r),
        ("pos_cov_valid", r["posCovValid"] != 0, "position covariance is valid"),
        ("vel_cov_valid", r["velCovValid"] != 0, "velocity covariance is valid"),
    ]
    for src, name, unit in (("posCov", "pos_cov", "m^2"), ("velCov", "vel_cov", "m^2/s^2")):
        out += [
            (f"{name}_{axes} [{unit}]", r[src][:, k], "covariance matrix element in the NED frame")
            for k, axes in enumerate(("nn", "ne", "nd", "ee", "ed", "dd"))
        ]
    return out


def _nav_geofence(m):
    r, b = m.r, m.b
    return [
        _itow(r),
        ("status", r["status"], "0 not available or not reliable, 1 active"),
        ("num_fences", r["numFences"], "geofences configured"),
        ("comb_state", r["combState"], "combined state: 0 unknown, 1 inside, 2 outside"),
        ("state", _lanes(m, b["state"]), "0 unknown, 1 inside, 2 outside"),
        ("id", _lanes(m, b["id"]), "geofence id, 0 when not available"),
    ]


def _nav_svin(m):
    r = m.r
    return [
        _itow(r),
        ("dur [s]", r["dur"], "observation time so far"),
        ("mean_x [m]", (r["meanX"] + r["meanXHP"] * 1e-2) * 1e-2, "mean position ECEF X"),
        ("mean_y [m]", (r["meanY"] + r["meanYHP"] * 1e-2) * 1e-2, "mean position ECEF Y"),
        ("mean_z [m]", (r["meanZ"] + r["meanZHP"] * 1e-2) * 1e-2, "mean position ECEF Z"),
        ("mean_acc [m]", r["meanAcc"] * 1e-4, "mean position accuracy"),
        ("obs", r["obs"], "position observations used"),
        ("valid", r["valid"] != 0, "the survey-in position is valid"),
        ("active", r["active"] != 0, "survey-in is in progress"),
    ]


def _nav_slas(m):
    r, b = m.r, m.b
    return [
        _itow(r),
        ("gms_lat [deg]", r["gmsLat"] * 1e-3, "latitude of the ground monitoring station"),
        ("gms_lon [deg]", r["gmsLon"] * 1e-3, "longitude of the ground monitoring station"),
        ("gms_code", r["gmsCode"], "code of the ground monitoring station"),
        ("qzss_sv_id", r["qzssSvId"], "satellite whose correction data is used"),
        ("gms_available", _bit(r["serviceFlags"], 0), "a ground monitoring station is available"),
        ("qzss_sv_available", _bit(r["serviceFlags"], 1), "a correction providing satellite is available"),
        ("test_mode", _bit(r["serviceFlags"], 2), "the satellite in use is in test mode"),
        ("cnt", r["cnt"], "pseudorange corrections listed"),
    ] + _pivot(m, _sv_keys(b), _sv_name, [("prc [m]", b["prc"] * 1e-2, np.float32, "pseudorange correction")])


def _nav_aopstatus(m):
    r = m.r
    return [
        _itow(r),
        ("use_aop", _bit(r["aopCfg"], 0), "AssistNow Autonomous is enabled"),
        ("status", r["status"], "AssistNow Autonomous: 0 idle, otherwise running"),
    ]


def _nav_pl(m):
    r = m.r
    frame = "0 invalid, 1 north-east-down, 2 longitudinal-lateral-vertical, 3 ellipse major-minor-vertical"
    reason = "0 not available, 1-29 solution not trustworthy, 30-100 not verified for this configuration"
    out = [_itow(r), ("tmir [%]", r["tmirCoeff"] * 10.0 ** r["tmirExp"], "target misleading information risk per epoch")]
    for src, name, unit in (("plPos", "pl_pos", "m"), ("plVel", "pl_vel", "m/s")):
        out += [
            (f"{name}_valid", r[f"{src}Valid"] != 0, "the protection level is valid"),
            (f"{name}_frame", r[f"{src}Frame"], frame),
            (f"{name}_reason", r[f"{src}Reason"], reason),
            (f"{name} [{unit}]", r[src].T * 1e-3, "protection level on each axis of the frame"),
            (f"{name}_horiz_orient [deg]", r[f"{src}HorizOrient"] * 1e-2, "orientation of the semi-major axis from true north, frame 3 only"),
        ]
    return out + [
        ("pl_time_valid", r["plTimeValid"] != 0, "the time protection level is valid"),
        ("pl_time_reason", r["plTimeReason"], reason),
        ("pl_time [ns]", r["plTime"], "time protection level"),
    ]


def _rxm_measx(m):
    r, b = m.r, m.b
    f4 = np.float32
    out = [
        ("num_sv", r["numSV"], "satellites listed"),
        ("tow_set", _bits(r["flags"], 0, 2), "time of week is set: 0 no, 1 or 2 yes"),
    ]
    for gnss in ("gps", "glo", "bds", "qzss"):
        out += [
            (f"{gnss}_tow [ms]", r[f"{gnss}TOW"], "measurement reference time"),
            (f"{gnss}_tow_acc [ms]", r[f"{gnss}TOWacc"] * 2.0**-4, "measurement reference time accuracy"),
        ]
    return out + _pivot(m, _sv_keys(b), _sv_name, [
        ("cno [dBHz]", b["cNo"], f4, "carrier-to-noise ratio"),
        ("mpath_indic", b["mpathIndic"], f4, "multipath: 0 not measured, 1 low, 2 medium, 3 high"),
        ("doppler_ms [m/s]", b["dopplerMS"] * 0.04, f4, "Doppler as range rate"),
        ("doppler_hz [Hz]", b["dopplerHz"] * 0.2, f4, "Doppler"),
        ("whole_chips", b["wholeChips"], f4, "whole part of the code phase"),
        ("frac_chips", b["fracChips"], f4, "fractional part of the code phase, 0 to 1023"),
        ("code_phase [ms]", b["codePhase"] * 2.0**-21, np.float64, "code phase"),
        ("int_code_phase [ms]", b["intCodePhase"], f4, "integer part of the code phase"),
        ("pseu_range_rms_err", b["pseuRangeRMSErr"], f4, "pseudorange RMS error index"),
    ])


def _rxm_svsi(m):
    r, b = m.r, m.b
    f4 = np.float32
    return [
        _itow(r),
        ("week", r["week"], "GPS week number"),
        ("num_vis", r["numVis"], "visible satellites"),
        ("num_sv", r["numSV"], "satellites listed"),
    ] + _pivot(m, _legacy_sv_keys(b["svid"]), _sv_name, [
        ("ura", _bits(b["svFlag"], 0, 4), f4, "user range accuracy index"),
        ("healthy", _bit(b["svFlag"], 4), f4, "satellite is healthy"),
        ("eph_valid", _bit(b["svFlag"], 5), f4, "ephemeris is valid"),
        ("alm_valid", _bit(b["svFlag"], 6), f4, "almanac is valid"),
        ("not_avail", _bit(b["svFlag"], 7), f4, "satellite is not available"),
        ("azim [deg]", b["azim"], f4, "azimuth"),
        ("elev [deg]", b["elev"], f4, "elevation"),
        ("alm_age [days]", _bits(b["age"], 0, 4) - 4.0, f4, "age of the almanac"),
        ("eph_age [h]", _bits(b["age"], 4, 4) - 4.0, f4, "age of the ephemeris"),
    ])


def _rxm_spartn(m):
    r = m.r
    return [
        ("msg_type", r["msgType"], "SPARTN message type"),
        ("sub_type", r["subType"], "SPARTN message subtype"),
        ("msg_used", _bits(r["flags"], 1, 2), "0 unknown, 1 not used, 2 used"),
    ]


def _rxm_cor(m):
    r = m.r
    return [
        ("msg_type", r["msgType"], "correction message type"),
        ("msg_sub_type", r["msgSubType"], "correction message subtype"),
        ("ebno [dB]", r["ebno"] * 2.0**-3, "energy per bit to noise density ratio, 0 when unknown"),
    ] + _bit_fields(r["statusInfo"], (
        (0, 5, "protocol", "0 unknown, 1 RTCM3, 2 SPARTN, 29 SPARTN from RXM-PMP, 30 RXM-QZSSL6"),
        (5, 2, "err_status", "0 unknown, 1 error-free, 2 erroneous"),
        (7, 2, "msg_used", "0 unknown, 1 not used, 2 used"),
        (9, 16, "correction_id", "RTCM3 reference station id, 65535 when not applicable"),
        (25, 1, "msg_type_valid", "msg_type is valid"),
        (26, 1, "msg_sub_type_valid", "msg_sub_type is valid"),
        (27, 1, "msg_input_handle", "the receiver has input handling support for the message"),
        (28, 2, "msg_encrypted", "0 unknown, 1 not encrypted, 2 encrypted"),
        (30, 2, "msg_decrypted", "0 unknown, 1 not decrypted, 2 decrypted"),
    ))


def _rxm_rlm(m):
    r = m.r
    return [
        ("type", r["type"], "1 short return link message, 2 long"),
        ("sv_id", r["svId"], "transmitting Galileo satellite"),
        ("beacon", r["beacon"].astype(np.uint64), "beacon identifier, 60 bits"),
        ("message", r["message"], "message code"),
        ("params", r["params"].astype(np.uint16), "first 16 bits of the parameters"),
    ]


def _rxm_imes(m):
    b = m.b
    p1, p2, p3 = b["position1_1"], b["position1_2"], b["position2_1"]
    short, medium = b["shortIdFrame"], b["mediumId_2"]
    f4, f8 = np.float32, np.float64
    return [("num_tx", m.r["numTx"], "transmitters listed")] + _pivot(m, b["txId"].astype(np.int64), lambda k: f"tx{k}", [
        ("cno [dBHz]", b["cno"], f4, "carrier-to-noise ratio"),
        ("doppler [Hz]", b["doppler"] * 2.0**-12, f4, "Doppler with respect to 1575.4282 MHz"),
        ("pos1_valid", _bit(p2, 24), f4, "position 1 is valid"),
        ("pos1_floor", _bits(p1, 0, 8) - 50.0, f4, "position 1 floor number"),
        ("pos1_lat [deg]", _signed(p1 >> 8, 23) * (180 / 2**23), f8, "position 1 latitude"),
        ("pos1_lon [deg]", _signed(p2, 24) * (360 / 2**24), f8, "position 1 longitude"),
        ("pos2_valid", _bit(p3, 23), f4, "position 2 is valid"),
        ("pos2_floor", _bits(p3, 0, 9) * 0.5 - 50.0, f4, "position 2 floor number"),
        ("pos2_alt [m]", _bits(p3, 9, 12) - 95.0, f4, "position 2 altitude"),
        ("pos2_acc", _bits(p3, 21, 2), f4, "position 2 accuracy: 0 undefined, 1 <7 m, 2 <15 m, 3 >15 m"),
        ("pos2_lat [deg]", b["lat"] * (180 / 2**24), f8, "position 2 latitude"),
        ("pos2_lon [deg]", b["lon"] * (360 / 2**25), f8, "position 2 longitude"),
        ("short_id", _bits(short, 0, 12), f4, "short id"),
        ("short_valid", _bit(short, 12), f4, "short id is valid"),
        ("medium_id", b["mediumIdLSB"] + _bit(medium, 0) * 2.0**32, f8, "medium id"),
        ("medium_valid", _bit(medium, 1), f4, "medium id is valid"),
    ])


def _rxm_pmp(m):
    r = m.r
    return [
        ("time_tag [ms]", r["timeTag"], "time since startup when the frame started"),
        ("unique_word", r["uniqueWord"].T, "received unique words"),
        ("service_identifier", r["serviceIdentifier"], "received service identifier"),
        ("unique_word_bit_errors", r["uniqueWordBitErrors"], "bit errors in both unique words"),
        ("fec_bits", r["fecBits"], "bits corrected by forward error correction"),
        ("ebno [dB]", r["ebno"] * 2.0**-3, "energy per bit to noise density ratio"),
    ]


def _rxm_qzssl6(m):
    r = m.r
    return [
        ("sv_id", r["svId"], "transmitting QZSS satellite"),
        ("cno [dBHz]", r["cno"] * 2.0**-8, "mean carrier-to-noise ratio"),
        ("time_tag [ms]", r["timeTag"], "local time at the start of the message"),
        ("group_delay [ns]", r["groupDelay"], "L6 group delay with respect to L2"),
        ("bit_err_corr", r["bitErrCorr"], "bit errors corrected by the Reed-Solomon decoder"),
    ] + _bit_fields(r["chInfo"], (
        (8, 2, "chn", "receiver channel"),
        (10, 1, "msg_name", "0 L6D, 1 L6E"),
        (12, 2, "err_status", "0 unknown, 1 error-free, 2 erroneous"),
        (14, 2, "ch_name", "0 channel A, 1 channel B"),
    ))


def _inf(m):
    texts = [m.u8[at:at + size].tobytes().decode("latin-1") for at, size in zip(m.at, m.size)]
    return [("length [B]", m.size.astype(np.uint16), "text length")] + _text_fields(m.n, range(m.n), texts)


def _ack(m):
    return [
        ("cls_id", m.r["clsID"], "class of the acknowledged message"),
        ("msg_id", m.r["msgID"], "id of the acknowledged message"),
    ]


def _upd_sos(m):
    return [
        ("cmd", m.r["cmd"], "2 backup creation acknowledge, 3 system restored from backup"),
        ("response", m.r["response"], "cmd 2: 0 not acknowledged, 1 acknowledged; cmd 3: 0 unknown, 1 failed, 2 restored, 3 no backup"),
    ]


def _mon_io(m):
    b = m.b
    f8 = np.float64
    return [
        ("rx_bytes [B]", _lanes(m, b["rxBytes"], f8), "bytes ever received on each port"),
        ("tx_bytes [B]", _lanes(m, b["txBytes"], f8), "bytes ever sent on each port"),
        ("parity_errs", _lanes(m, b["parityErrs"]), "100 ms timeslots with parity errors"),
        ("framing_errs", _lanes(m, b["framingErrs"]), "100 ms timeslots with framing errors"),
        ("overrun_errs", _lanes(m, b["overrunErrs"]), "100 ms timeslots with overrun errors"),
        ("break_cond", _lanes(m, b["breakCond"]), "100 ms timeslots with break conditions"),
    ]


def _mon_ver(m):
    rows = np.concatenate([np.arange(m.n), np.arange(m.n), m.rows])
    texts = np.concatenate([m.r["swVersion"], m.r["hwVersion"], m.b["extension"]])
    return [
        ("num_extensions", _per_row(m).astype(np.uint8), "extension strings listed"),
    ] + _text_fields(m.n, rows, [text.decode("latin-1") for text in texts])


def _mon_msgpp(m):
    r = m.r
    return [
        (f"port{port}.msgs", r["msg"][:, port].T, "messages parsed per protocol: [0] UBX, [1] NMEA, [2] RTCM2, [5] RTCM3")
        for port in range(6)
    ] + [("skipped [B]", r["skipped"].T, "bytes skipped on each port")]


def _mon_buf(m):
    r = m.r
    out = [
        ("pending [B]", r["pending"].T, "bytes pending for each target"),
        ("usage [%]", r["usage"].T, "maximum buffer usage in the last period for each target"),
        ("peak_usage [%]", r["peakUsage"].T, "maximum buffer usage for each target"),
    ]
    if "errors" in r.dtype.names:
        out += [
            ("t_usage [%]", r["tUsage"], "maximum buffer usage in the last period for all targets"),
            ("t_peak_usage [%]", r["tPeakUsage"], "maximum buffer usage for all targets"),
        ] + _bit_fields(r["errors"], (
            (0, 6, "limit", "bit mask of the targets whose buffer limit was reached"),
            (6, 1, "mem", "memory allocation error"),
            (7, 1, "alloc", "allocation error, the transmitter buffer is full"),
        ))
    return out


def _mon_hw2(m):
    r = m.r
    return [
        ("ofs_i", r["ofsI"], "imbalance of the I-part of the complex signal"),
        ("mag_i", r["magI"], "magnitude of the I-part of the complex signal"),
        ("ofs_q", r["ofsQ"], "imbalance of the Q-part of the complex signal"),
        ("mag_q", r["magQ"], "magnitude of the Q-part of the complex signal"),
        ("cfg_source", r["cfgSource"], "low-level configuration source: 102 flash, 111 OTP, 112 pins, 114 ROM"),
        ("low_lev_cfg", r["lowLevCfg"], "low-level configuration"),
        ("post_status", r["postStatus"], "power-on self test status"),
    ]


def _mon_rxr(m):
    return [("awake", _bit(m.r["flags"], 0), "the receiver is not in backup mode")]


def _mon_patch(m):
    b = m.b
    f8 = np.float64
    return [
        ("n_entries", m.r["nEntries"], "patches reported"),
        ("activated", _lanes(m, _bit(b["patchInfo"], 0)), "the patch is active"),
        ("location", _lanes(m, _bits(b["patchInfo"], 1, 2)), "0 OTP, 1 ROM, 2 battery-backed RAM, 3 file system"),
        ("comparator_number", _lanes(m, b["comparatorNumber"], f8), "comparator number"),
        ("patch_address", _lanes(m, b["patchAddress"], f8), "address targeted by the patch"),
        ("patch_data", _lanes(m, b["patchData"], f8), "data inserted at the address"),
    ]


def _mon_gnss(m):
    r = m.r
    gnss = ("gps", "glonass", "beidou", "galileo")
    out = [("simultaneous", r["simultaneous"], "maximum number of concurrent major GNSS")]
    for src, name in (("supported", "supported"), ("defaultGnss", "default"), ("enabled", "enabled")):
        out += _bit_fields(r[src], [(k, 1, f"{name}.{g}", f"{g} is {name}") for k, g in enumerate(gnss)])
    return out


def _mon_smgr(m):
    r = m.r
    out = [
        ("itow [ms]", r["iTOW"], "time of week"),
        ("disc_src", r["discSrc"], "disciplining source: 0 internal oscillator, 1 GNSS, 2 EXTINT0, 3 EXTINT1, 4 internal and 5 external oscillator measured by the host"),
        ("gnss_avail", _bit(r["gnss"], 0), "GNSS is present"),
    ]
    for src, name in (("intOsc", "int_osc"), ("extOsc", "ext_osc")):
        out += _bit_fields(r[src], (
            (0, 4, f"{name}_state", "0 autonomous, 1 calibrating, 2 steered by the host, 3 idle"),
            (4, 1, f"{name}_calib", "the oscillator gain is calibrated"),
            (5, 1, f"{name}_disc", "the signal is disciplined"),
        ))
    for src, name in (("extInt0", "ext_int0"), ("extInt1", "ext_int1")):
        out += _bit_fields(r[src], (
            (0, 1, f"{name}_avail", "a signal is present at this input"),
            (1, 1, f"{name}_type", "0 frequency, 1 time"),
            (2, 1, f"{name}_feedback", "the source is used as feedback of the external oscillator"),
        ))
    return out


def _mon_spt(m):
    r, b = m.r, m.b
    out = [
        ("num_sensor", r["numSensor"], "sensors reported"),
        ("num_res", r["numRes"], "results reported"),
        ("sensor_id", _lanes(m, b["sensorId"]), "sensor model"),
        ("drv_ver_maj", _lanes(m, _bits(b["drvVer"], 0, 4)), "driver major version"),
        ("drv_ver_min", _lanes(m, _bits(b["drvVer"], 4, 4)), "driver minor version"),
        ("test_state", _lanes(m, b["testState"]), "0 not started, 1 not finished, 2 failed to finish, 3 finished"),
    ]
    sensors = _per_row(m).astype(np.int64)
    m.rows, m.slot, b = _repeat(m, MON_SPT.itemsize + sensors * MON_SPT_SENSOR.itemsize, MON_SPT_RES, r["numRes"])
    return out + [
        ("res_sensor_id", _lanes(m, b["sensorIdRes"]), "sensor model of the result"),
        ("res_sensor_type", _lanes(m, b["sensorType"]), "sensor type and axis of the result"),
        ("res_type", _lanes(m, b["resType"]), "1-3 measurement without, with positive, with negative self-test offset, 4-7 limits, 8 self-test passed"),
        ("res_value", _lanes(m, b["value"], np.float64), "result value"),
    ]


def _mon_span(m):
    b = m.b
    out = [("num_rf_blocks", m.r["numRfBlocks"], "RF blocks listed")]
    for k in np.unique(m.slot):
        sel = m.slot == k
        rows, block = m.rows[sel], b[sel]
        spectrum = np.full((256, m.n), np.nan, np.float32)
        spectrum[:, rows] = block["spectrum"].T * 2.0**-2
        out.append((f"rf{k}.spectrum [dB]", spectrum, "amplitude of bin i, at center + span * (i - 127) / 256"))
        for name, values, tip in (
            ("span [Hz]", block["span"], "spectrum span"), ("res [Hz]", block["res"], "spectrum resolution"),
            ("center [Hz]", block["center"], "center of the spectrum"),
            ("pga [dB]", block["pga"], "programmable gain amplifier"),
        ):
            series = np.full(m.n, np.nan)
            series[rows] = values
            out.append((f"rf{k}.{name}", series, tip))
    return out


def _mon_batch(m):
    r = m.r
    return [
        ("fill_level", r["fillLevel"], "epochs stored in the batching buffer"),
        ("drops_all", r["dropsAll"], "epochs dropped since startup"),
        ("drops_since_mon", r["dropsSinceMon"], "epochs dropped since the last MON-BATCH"),
        ("next_msg_cnt", r["nextMsgCnt"], "msg_cnt of the next LOG-BATCH"),
    ]


def _mon_comms(m):
    r, b = m.r, m.b
    f4, f8 = np.float32, np.float64
    protocols = r["protIds"][m.rows]
    columns = [
        ("tx_pending [B]", b["txPending"], f4, "bytes pending in the transmitter buffer"),
        ("tx_bytes [B]", b["txBytes"], f8, "bytes ever sent"),
        ("tx_usage [%]", b["txUsage"], f4, "maximum transmitter buffer usage in the last period"),
        ("tx_peak_usage [%]", b["txPeakUsage"], f4, "maximum transmitter buffer usage"),
        ("rx_pending [B]", b["rxPending"], f4, "bytes in the receiver buffer"),
        ("rx_bytes [B]", b["rxBytes"], f8, "bytes ever received"),
        ("rx_usage [%]", b["rxUsage"], f4, "maximum receiver buffer usage in the last period"),
        ("rx_peak_usage [%]", b["rxPeakUsage"], f4, "maximum receiver buffer usage"),
        ("overrun_errs", b["overrunErrs"], f4, "100 ms timeslots with overrun errors"),
        ("skipped [B]", b["skipped"], f8, "bytes skipped"),
    ] + [
        (f"msgs_{PROTOCOL_NAME.get(int(p), f'prot{p}')}", (b["msgs"] * (protocols == p)).sum(axis=1), f4, "messages parsed for this protocol")
        for p in np.unique(protocols[protocols != 0xFF])
    ]
    return [("n_ports", r["nPorts"], "ports listed")] + _bit_fields(r["txErrors"], (
        (0, 1, "mem", "memory allocation error"),
        (1, 1, "alloc", "allocation error, the transmitter buffer is full"),
        (2, 3, "output_port", "port this message was sent on: 0 n/a, 1 I2C, 2 UART1, 3 UART2, 4 USB, 5 SPI"),
    )) + _pivot(m, b["portId"].astype(np.int64), lambda k: PORT_NAME.get(int(k), f"port_{k:04x}"), columns)


def _mon_hw3(m):
    r, b = m.r, m.b
    mask = b["pinMask"]
    return [("n_pins", r["nPins"], "pins listed")] + _bit_fields(r["flags"], (
        (0, 1, "rtc_calib", "the RTC is calibrated"),
        (1, 1, "safe_boot", "the receiver is in safe boot mode"),
        (2, 1, "xtal_absent", "the RTC crystal is absent"),
    )) + [(name, _lanes(m, values), tip) for name, values, tip in [
        ("pin_id", b["pinId"], "pin identifier"),
        ("vp", b["VP"], "virtual pin mapping"),
    ] + _bit_fields(mask, (
        (0, 1, "periph_pio", "0 peripheral, 1 PIO"),
        (1, 3, "pin_bank", "bank of the pin, 0 is A"),
        (4, 1, "direction", "0 input, 1 output"),
        (5, 1, "value", "0 low, 1 high"),
        (6, 1, "vp_manager", "used by the virtual pin manager"),
        (7, 1, "pio_irq", "interrupt is enabled"),
        (8, 1, "pio_pull_high", "pull high resistor is used"),
        (9, 1, "pio_pull_low", "pull low resistor is used"),
    ))]


def _mon_sys(m):
    r = m.r
    return [
        ("boot_type", r["bootType"], "0 unknown, 1 cold start, 2 watchdog, 3 hardware reset, 4 hardware backup, 5 software backup, 6 software reset, 7-10 supply failure, 11 system reset"),
        ("cpu_load [%]", r["cpuLoad"], "highest load of the realtime tasks"),
        ("cpu_load_max [%]", r["cpuLoadMax"], "maximum load since restart"),
        ("mem_usage [%]", r["memUsage"], "highest dynamic memory usage"),
        ("mem_usage_max [%]", r["memUsageMax"], "maximum dynamic memory usage since restart"),
        ("io_usage [%]", r["ioUsage"], "highest I/O bandwidth usage"),
        ("io_usage_max [%]", r["ioUsageMax"], "maximum I/O bandwidth usage since restart"),
        ("run_time [s]", r["runTime"], "time since restart"),
        ("notice_count", r["noticeCount"], "notices since restart"),
        ("warn_count", r["warnCount"], "warnings since restart"),
        ("error_count", r["errorCount"], "errors since restart"),
        ("temp_value [degC]", r["tempValue"], "temperature"),
    ]


def _aid_ini(m):
    r = m.r
    pos, flags = r["pos"], r["flags"]
    lla, clock_f = _bit(flags, 5), _bit(flags, 4)
    utc = _bit(flags, 10)
    return _bit_fields(flags, (
        (0, 1, "pos_valid", "position is valid"),
        (1, 1, "time_valid", "time is valid"),
        (2, 1, "clock_d_valid", "clk_d is valid"),
        (3, 1, "time_pulse", "a time pulse is used"),
        (4, 1, "clock_f_valid", "freq is valid"),
        (6, 1, "alt_invalid", "altitude is not valid"),
        (7, 1, "prev_tm", "the time mark before this message is used"),
    )) + [
        ("ecef_x [m]", np.where(lla, np.nan, pos[:, 0] * 1e-2), "ECEF X"),
        ("ecef_y [m]", np.where(lla, np.nan, pos[:, 1] * 1e-2), "ECEF Y"),
        ("ecef_z [m]", np.where(lla, np.nan, pos[:, 2] * 1e-2), "ECEF Z"),
        ("lat [deg]", np.where(lla, pos[:, 0] * 1e-7, np.nan), "latitude"),
        ("lon [deg]", np.where(lla, pos[:, 1] * 1e-7, np.nan), "longitude"),
        ("alt [m]", np.where(lla, pos[:, 2] * 1e-2, np.nan), "altitude"),
        ("pos_acc [m]", r["posAcc"] * 1e-2, "position accuracy"),
        ("week", np.where(utc, np.nan, r["wnoOrDate"]), "GPS week number; NaN when the time is given as UTC"),
        ("tow [s]", np.where(utc, np.nan, r["towOrTime"] * 1e-3 + r["towNs"] * 1e-9), "time of week; NaN when the time is given as UTC"),
        ("t_acc [s]", r["tAccMs"] * 1e-3 + r["tAccNs"] * 1e-9, "time accuracy"),
        ("clk_d [ns/s]", np.where(clock_f, np.nan, r["clkDOrFreq"]), "clock drift"),
        ("clk_d_acc [ns/s]", np.where(clock_f, np.nan, r["clkDAccOrFreqAcc"]), "clock drift accuracy"),
        ("freq [Hz]", np.where(clock_f, r["clkDOrFreq"] * 1e-2, np.nan), "clock frequency"),
        ("freq_acc [ppb]", np.where(clock_f, r["clkDAccOrFreqAcc"], np.nan), "clock frequency accuracy"),
    ]


def _aid_hui(m):
    r = m.r
    return [
        ("health", r["health"], "bit mask of the healthy GPS satellites, bit 0 is G01"),
        ("utc_a0 [s]", r["utcA0"], "UTC parameter A0"),
        ("utc_a1 [s/s]", r["utcA1"], "UTC parameter A1"),
        ("utc_tow [s]", r["utcTOW"], "UTC reference time of week"),
        ("utc_wnt", r["utcWNT"], "UTC reference week number"),
        ("utc_ls [s]", r["utcLS"], "leap seconds before the event"),
        ("utc_wnf", r["utcWNF"], "week number of the next leap second event"),
        ("utc_dn", r["utcDN"], "day of week of the next leap second event"),
        ("utc_lsf [s]", r["utcLSF"], "leap seconds after the event"),
        ("klob_a", r["klobA"].T, "Klobuchar alpha parameters"),
        ("klob_b", r["klobB"].T, "Klobuchar beta parameters"),
    ] + _bit_fields(r["flags"], (
        (0, 1, "health_valid", "health is valid"),
        (1, 1, "utc_valid", "the UTC parameters are valid"),
        (2, 1, "klob_valid", "the Klobuchar parameters are valid"),
    ))


def _aid_alm(m):
    return [
        ("sv_id", m.r["svid"], "GPS satellite of the almanac"),
        ("week", m.r["week"], "issue week of the almanac, 0 when not available"),
        ("available", m.size > AID_ALM.itemsize, "the message carries almanac words"),
    ]


def _aid_eph(m):
    return [
        ("sv_id", m.r["svid"], "GPS satellite of the ephemeris"),
        ("how", m.r["how"], "hand-over word of the first subframe, 0 when not available"),
        ("available", m.size > AID_EPH.itemsize, "the message carries ephemeris words"),
    ]


def _aid_aop(m):
    return [
        ("gnss_id", m.r["gnssId"], "GNSS of the satellite"),
        ("sv_id", m.r["svId"], "satellite of the AssistNow Autonomous data"),
    ]


def _tim_svin(m):
    r = m.r
    return [
        ("dur [s]", r["dur"], "observation time so far"),
        ("mean_x [m]", r["meanX"] * 1e-2, "mean position ECEF X"),
        ("mean_y [m]", r["meanY"] * 1e-2, "mean position ECEF Y"),
        ("mean_z [m]", r["meanZ"] * 1e-2, "mean position ECEF Z"),
        ("mean_v [m^2]", r["meanV"] * 1e-6, "mean position 3D variance"),
        ("obs", r["obs"], "position observations used"),
        ("valid", r["valid"] != 0, "the survey-in position is valid"),
        ("active", r["active"] != 0, "survey-in is in progress"),
    ]


def _tim_vrfy(m):
    r = m.r
    return [
        ("tow [s]", r["itow"] * 1e-3 + r["frac"] * 1e-9, "time of week received from the source"),
        ("wno", r["wno"], "week number"),
        ("delta [s]", r["deltaMs"] * 1e-3 + r["deltaNs"] * 1e-9, "current time minus sourced time"),
        ("src", _bits(r["flags"], 0, 3), "aiding time source: 0 none, 2 RTC, 3 assistance data"),
    ]


def _tim_dosc(m):
    return [("value", m.r["value"], "raw value for the DAC controlling the external oscillator")]


def _tim_tos(m):
    r = m.r
    flags = r["flags"]
    return _bit_fields(flags, (
        (0, 1, "leap_now", "currently in a leap second"),
        (1, 1, "leap_soon", "a leap second is scheduled in the current minute"),
        (2, 1, "leap_positive", "the leap second is positive"),
        (3, 1, "time_in_limit", "the time pulse is within tolerance"),
        (4, 1, "int_osc_in_limit", "the internal oscillator is within tolerance"),
        (5, 1, "ext_osc_in_limit", "the external oscillator is within tolerance"),
        (6, 1, "gnss_time_valid", "GNSS time is valid"),
        (7, 1, "utc_time_valid", "UTC is valid"),
        (8, 3, "disc_src", "disciplining source: 0 internal oscillator, 1 GNSS, 2 EXTINT0, 3 EXTINT1, 4 internal and 5 external oscillator measured by the host"),
        (11, 1, "raim", "(T)RAIM is active"),
        (12, 1, "coh_pulse", "coherent pulse generation is in operation"),
        (13, 1, "locked_pulse", "the time pulse is locked"),
    )) + [
        ("gnss_id", r["gnssId"], "GNSS used for the GNSS time"),
        ("utc [s]", _utc(r["utc"], 0.0, _bit(flags, 7)), "UTC of the pulse as seconds since the Unix epoch; NaN until UTC is valid"),
        ("utc_standard", r["utcStandard"], "UTC source: 0 unknown, 3 USNO, 6 Soviet Union, 7 NTSC"),
        ("utc_offset [ns]", r["utcOffset"], "offset between the pulse and the top of the UTC second"),
        ("utc_uncertainty [ns]", r["utcUncertainty"], "uncertainty of utc_offset"),
        ("week", r["week"], "GNSS week number"),
        ("tow [s]", r["TOW"], "GNSS time of week"),
        ("gnss_offset [ns]", r["gnssOffset"], "offset between the pulse and the top of the GNSS second"),
        ("gnss_uncertainty [ns]", r["gnssUncertainty"], "uncertainty of gnss_offset"),
        ("int_osc_offset [ppb]", r["intOscOffset"] * 2.0**-8, "internal oscillator frequency offset"),
        ("int_osc_uncertainty [ppb]", r["intOscUncertainty"] * 2.0**-8, "uncertainty of int_osc_offset"),
        ("ext_osc_offset [ppb]", r["extOscOffset"] * 2.0**-8, "external oscillator frequency offset"),
        ("ext_osc_uncertainty [ppb]", r["extOscUncertainty"] * 2.0**-8, "uncertainty of ext_osc_offset"),
    ]


def _tim_smeas(m):
    r, b = m.r, m.b
    f4, f8 = np.float32, np.float64
    return [
        ("itow [ms]", r["iTOW"], "time of week"),
        ("num_meas", r["numMeas"], "measurements listed"),
    ] + _pivot(m, b["sourceId"].astype(np.int64), lambda k: SYNC_SOURCE_NAME.get(int(k), f"source{k}"), [
        ("freq_valid", _bit(b["flags"], 0), f4, "the frequency measurement is valid"),
        ("phase_valid", _bit(b["flags"], 1), f4, "the phase measurement is valid"),
        ("phase_offset [ns]", b["phaseOffset"] + b["phaseOffsetFrac"] * 2.0**-8, f8, "phase offset, positive when the source lags"),
        ("phase_unc [ns]", b["phaseUnc"] + b["phaseUncFrac"] * 2.0**-8, f8, "phase uncertainty, 1 sigma"),
        ("freq_offset [ppb]", b["freqOffset"] * 2.0**-8, f8, "frequency offset, positive when the source is fast"),
        ("freq_unc [ppb]", b["freqUnc"] * 2.0**-8, f8, "frequency uncertainty, 1 sigma"),
    ])


def _tim_vcocal(m):
    r = m.r
    return [
        ("osc_id", r["oscId"], "0 internal oscillator, 1 external oscillator"),
        ("gain_uncertainty", r["gainUncertainty"] * 2.0**-16, "relative gain uncertainty, 0 when calibration failed"),
        ("gain_vco", r["gainVco"] * 2.0**-16, "gain in ppb per raw LSB, 0 when calibration failed"),
    ]


def _tim_fchg(m):
    r = m.r
    return [
        ("itow [ms]", r["iTOW"], "time of week"),
        ("int_delta_freq [ppb]", r["intDeltaFreq"] * 2.0**-8, "frequency increment of the internal oscillator"),
        ("int_delta_freq_unc [ppb]", r["intDeltaFreqUnc"] * 2.0**-8, "uncertainty of int_delta_freq"),
        ("int_raw", r["intRaw"], "raw DAC setting of the internal oscillator"),
        ("ext_delta_freq [ppb]", r["extDeltaFreq"] * 2.0**-8, "frequency increment of the external oscillator"),
        ("ext_delta_freq_unc [ppb]", r["extDeltaFreqUnc"] * 2.0**-8, "uncertainty of ext_delta_freq"),
        ("ext_raw", r["extRaw"], "raw DAC setting of the external oscillator"),
    ]


def _esf_meas(m):
    r = m.r
    flags = r["flags"]
    fits = (m.size - ESF_MEAS.itemsize - 4 * _bit(flags, 3)) // ESF_MEAS_DATA.itemsize
    listed = _bits(flags, 11, 5).astype(np.int64)
    rows, _, b = _repeat(m, ESF_MEAS.itemsize, ESF_MEAS_DATA, np.where(listed > 0, np.minimum(listed, fits), fits))
    return [
        ("rtc", _tag_clock(r["timeTag"], m.t), "time_tag fitted to the log clock; message arrival when the tags are reset"),
        ("time_tag", r["timeTag"], "sensor time tag"),
        ("id", r["id"], "data provider id"),
        ("time_mark_sent", _bits(flags, 0, 2), "time mark signal: 0 none, 1 on EXTINT0, 2 on EXTINT1"),
        ("time_mark_edge", _bit(flags, 2), "0 rising edge, 1 falling edge"),
    ] + _sensor_fields(m.n, rows, b["data"])


def _esf_raw(m):
    rows, _, b = _repeat(m, ESF_RAW.itemsize, ESF_RAW_DATA, m.size)
    keys, sample = np.unique(rows << 32 | b["sTtag"], return_inverse=True)
    tag = (keys & 0xFFFFFFFF).astype(np.uint32)
    return [
        ("rtc", _tag_clock(tag, m.t[keys >> 32]), "s_ttag fitted to the log clock; message arrival when the tags are reset"),
        ("s_ttag", tag, "sensor time tag"),
    ] + _sensor_fields(keys.size, sample, b["data"])


def _esf_status(m):
    r, b = m.r, m.b
    init = "0 off, 1 initializing, 2 initialized"
    f4 = np.float32
    return [
        _itow(r),
        ("fusion_mode", r["fusionMode"], "0 initialization, 1 fusion, 2 suspended, 3 disabled"),
        ("wt_init_status", _bits(r["initStatus1"], 0, 2), f"wheel tick factor: {init}"),
        ("mnt_alg_status", _bits(r["initStatus1"], 2, 3), f"IMU-mount alignment: {init}, 3 initialized"),
        ("ins_init_status", _bits(r["initStatus1"], 5, 2), f"INS: {init}"),
        ("imu_init_status", _bits(r["initStatus2"], 0, 2), f"IMU: {init}"),
        ("num_sens", r["numSens"], "sensors listed"),
    ] + _pivot(m, _bits(b["sensStatus1"], 0, 6).astype(np.int64), lambda k: SENSOR.get(int(k), (f"type{k}",))[0], [
        ("used", _bit(b["sensStatus1"], 6), f4, "used in the sensor fusion solution"),
        ("ready", _bit(b["sensStatus1"], 7), f4, "set up but not used"),
        ("calib_status", _bits(b["sensStatus2"], 0, 2), f4, "0 not calibrated, 1 calibrating, 2 or 3 calibrated"),
        ("time_status", _bits(b["sensStatus2"], 2, 2), f4, "0 no data, 1 tagged by the first byte, 2 by event input, 3 by the data"),
        ("freq [Hz]", b["freq"], f4, "observation frequency"),
        ("bad_meas", _bit(b["faults"], 0), f4, "bad measurements detected"),
        ("bad_ttag", _bit(b["faults"], 1), f4, "bad measurement time tags detected"),
        ("missing_meas", _bit(b["faults"], 2), f4, "missing or misaligned measurements detected"),
        ("noisy_meas", _bit(b["faults"], 3), f4, "high measurement noise detected"),
    ])


def _esf_alg(m):
    r = m.r
    return [
        _itow(r),
        ("auto_mnt_alg_on", _bit(r["flags"], 0), "automatic IMU-mount alignment is running"),
        ("status", _bits(r["flags"], 1, 3), "0 fixed angles, 1 roll/pitch alignment, 2 roll/pitch/yaw alignment, 3 coarse, 4 fine"),
        ("tilt_alg_error", _bit(r["error"], 0), "roll or pitch alignment error"),
        ("yaw_alg_error", _bit(r["error"], 1), "yaw alignment error"),
        ("angle_error", _bit(r["error"], 2), "Euler angle singularity"),
        ("yaw [deg]", r["yaw"] * 1e-2, "IMU-mount yaw"),
        ("pitch [deg]", r["pitch"] * 1e-2, "IMU-mount pitch"),
        ("roll [deg]", r["roll"] * 1e-2, "IMU-mount roll"),
    ]


def _ins(m):
    r = m.r
    out = [_itow(r)]
    for src, name, unit, scale, first_bit in (
        ("angRate", "ang_rate", "deg/s", 1e-3, 8), ("accel", "accel", "m/s^2", 1e-2, 11),
    ):
        for k, axis in enumerate("xyz"):
            out += [
                (f"{axis}_{name} [{unit}]", r[src][:, k] * scale, "compensated vehicle dynamics"),
                (f"{axis}_{name}_valid", _bit(r["bitfield0"], first_bit + k), f"{axis}_{name} is valid"),
            ]
    return out


def _hnr_pvt(m):
    r = m.r
    valid, flags = r["valid"], r["flags"]
    return [
        _itow(r),
        ("utc [s]", _utc(r["utc"], r["nano"], _bit(valid, 0) & _bit(valid, 1)), "UTC as seconds since the Unix epoch; NaN until date and time are valid"),
        ("valid_date", _bit(valid, 0), "UTC date is valid"),
        ("valid_time", _bit(valid, 1), "UTC time of day is valid"),
        ("fully_resolved", _bit(valid, 2), "UTC time of day is fully resolved, no seconds uncertainty"),
        ("gps_fix", r["gpsFix"], FIX_TYPE),
        ("gps_fix_ok", _bit(flags, 0), "fix is within the DOP and accuracy masks"),
        ("diff_soln", _bit(flags, 1), "differential corrections were applied"),
        ("wkn_set", _bit(flags, 2), "week number is valid"),
        ("tow_set", _bit(flags, 3), "time of week is valid"),
        ("head_veh_valid", _bit(flags, 4), "head_veh is valid"),
        ("lat [deg]", r["lat"] * 1e-7, "latitude"),
        ("lon [deg]", r["lon"] * 1e-7, "longitude"),
        ("height [m]", r["height"] * 1e-3, "height above the ellipsoid"),
        ("h_msl [m]", r["hMSL"] * 1e-3, "height above mean sea level"),
        ("g_speed [m/s]", r["gSpeed"] * 1e-3, "2D ground speed"),
        ("speed [m/s]", r["speed"] * 1e-3, "3D speed"),
        ("head_mot [deg]", r["headMot"] * 1e-5, "2D heading of motion"),
        ("head_veh [deg]", r["headVeh"] * 1e-5, "2D heading of the vehicle"),
        ("h_acc [m]", r["hAcc"] * 1e-3, "horizontal accuracy estimate"),
        ("v_acc [m]", r["vAcc"] * 1e-3, "vertical accuracy estimate"),
        ("s_acc [m/s]", r["sAcc"] * 1e-3, "speed accuracy estimate"),
        ("head_acc [deg]", r["headAcc"] * 1e-5, "heading accuracy estimate"),
    ]


def _mga_flash_ack(m):
    return [
        ("ack", m.r["ack"], "0 written to flash, 1 retransmission required, 2 give up"),
        ("sequence", m.r["sequence"], "acknowledged sequence number, 65535 for the stop message"),
    ]


def _mga_ack(m):
    r = m.r
    return [
        ("type", r["type"], "0 the message was not used, 1 accepted"),
        ("info_code", r["infoCode"], "0 accepted, 1 time unknown, 2 version not supported, 3 wrong size, 4 not stored, 5 not ready, 6 unknown type"),
        ("msg_id", r["msgId"], "id of the acknowledged MGA message"),
        ("msg_payload_start", r["msgPayloadStart"], "first 4 bytes of the acknowledged payload"),
    ]


def _log_info(m):
    r = m.r
    return [
        ("filestore_capacity [B]", r["filestoreCapacity"], "capacity of the filestore"),
        ("current_max_log_size [B]", r["currentMaxLogSize"], "maximum size of the current log"),
        ("current_log_size [B]", r["currentLogSize"], "space occupied by the current log"),
        ("entry_count", r["entryCount"], "entries in the log"),
        ("oldest [s]", _utc(r["oldest"], 0.0, True), "oldest entry as UTC seconds since the Unix epoch"),
        ("newest [s]", _utc(r["newest"], 0.0, True), "newest entry as UTC seconds since the Unix epoch"),
    ] + _bit_fields(r["status"], (
        (3, 1, "recording", "log entry recording is turned on"),
        (4, 1, "inactive", "no log is present"),
        (5, 1, "circular", "the log is circular"),
    ))


def _log_entry(r):
    return [
        ("entry_index", r["entryIndex"], "index of the log entry"),
        ("utc [s]", _utc(r["utc"], 0.0, True), "entry time as UTC seconds since the Unix epoch; NaN when unknown"),
    ]


def _log_retrievepos(m):
    r = m.r
    return _log_entry(r) + [
        ("lat [deg]", r["lat"] * 1e-7, "latitude"),
        ("lon [deg]", r["lon"] * 1e-7, "longitude"),
        ("h_msl [m]", r["hMSL"] * 1e-3, "height above mean sea level"),
        ("h_acc [m]", r["hAcc"] * 1e-3, "horizontal accuracy estimate"),
        ("g_speed [m/s]", r["gSpeed"] * 1e-3, "2D ground speed"),
        ("heading [deg]", r["heading"] * 1e-5, "heading"),
        ("fix_type", r["fixType"], FIX_TYPE),
        ("num_sv", r["numSV"], "satellites used in the solution"),
    ]


def _log_retrieveposextra(m):
    return _log_entry(m.r) + [("distance [m]", m.r["distance"], "odometer distance since the last reset")]


def _log_retrievestring(m):
    r = m.r
    size = np.minimum(r["byteCount"], m.size - LOG_RETRIEVESTRING.itemsize)
    at = m.at + LOG_RETRIEVESTRING.itemsize
    texts = [m.u8[a:a + n].tobytes().decode("latin-1") for a, n in zip(at, size)]
    return _log_entry(r) + [("byte_count [B]", r["byteCount"], "string length")] + _text_fields(m.n, range(m.n), texts)


def _log_findtime(m):
    return [("entry_number", m.r["entryNumber"], "index of the log entry found, 4294967295 when none was")]


def _log_batch(m):
    r = m.r
    pvt, odo = _bit(r["contentValid"], 0), _bit(r["contentValid"], 1)
    valid, flags = r["valid"], r["flags"]

    def only(ok, values):
        return np.where(ok, values, np.nan)

    return [
        ("itow [ms]", only(pvt, r["iTOW"]), "GPS time of week of the batched epoch"),
        ("extra_pvt", pvt, "the extra PVT fields are valid; they are NaN otherwise"),
        ("extra_odo", odo, "the odometer fields are valid; they are NaN otherwise"),
        ("msg_cnt", r["msgCnt"], "message counter"),
        ("utc [s]", _utc(r["utc"], r["fracSec"], _bit(valid, 0) & _bit(valid, 1)), "UTC of the batched epoch as seconds since the Unix epoch"),
        ("valid_date", _bit(valid, 0), "UTC date is valid"),
        ("valid_time", _bit(valid, 1), "UTC time of day is valid"),
        ("t_acc [ns]", only(pvt, r["tAcc"]), "time accuracy estimate"),
        ("fix_type", r["fixType"], FIX_TYPE),
        ("gnss_fix_ok", _bit(flags, 0), "fix is within the DOP and accuracy masks"),
        ("diff_soln", _bit(flags, 1), "differential corrections were applied"),
        ("psm_state", _bits(flags, 2, 3), "power save mode state"),
        ("num_sv", only(pvt, r["numSV"]), "satellites used in the solution"),
        ("lat [deg]", r["lat"] * 1e-7, "latitude"),
        ("lon [deg]", r["lon"] * 1e-7, "longitude"),
        ("height [m]", r["height"] * 1e-3, "height above the ellipsoid"),
        ("h_msl [m]", only(pvt, r["hMSL"] * 1e-3), "height above mean sea level"),
        ("h_acc [m]", r["hAcc"] * 1e-3, "horizontal accuracy estimate"),
        ("v_acc [m]", only(pvt, r["vAcc"] * 1e-3), "vertical accuracy estimate"),
        ("vel_n [m/s]", only(pvt, r["velN"] * 1e-3), "NED north velocity"),
        ("vel_e [m/s]", only(pvt, r["velE"] * 1e-3), "NED east velocity"),
        ("vel_d [m/s]", only(pvt, r["velD"] * 1e-3), "NED down velocity"),
        ("g_speed [m/s]", r["gSpeed"] * 1e-3, "2D ground speed"),
        ("head_mot [deg]", r["headMot"] * 1e-5, "2D heading of motion"),
        ("s_acc [m/s]", only(pvt, r["sAcc"] * 1e-3), "speed accuracy estimate"),
        ("head_acc [deg]", only(pvt, r["headAcc"] * 1e-5), "heading accuracy estimate"),
        ("p_dop", only(pvt, r["pDOP"] * 0.01), "position dilution of precision"),
        ("distance [m]", only(odo, r["distance"]), "ground distance since the last reset"),
        ("total_distance [m]", only(odo, r["totalDistance"]), "total cumulative ground distance"),
        ("distance_std [m]", only(odo, r["distanceStd"]), "ground distance accuracy, 1 sigma"),
    ]


def _sec_uniqid(m):
    raw = m.r["uniqueId"]
    unique_id = np.zeros(m.n, np.uint64)
    for k in range(raw.shape[1]):
        unique_id = unique_id << np.uint64(8) | raw[:, k]
    return [("unique_id", unique_id, "unique chip id")]


def _sec_sig(m):
    r = m.r
    jamming = "0 unknown, 1 no jamming, 2 warning, 3 critical"
    spoofing = "0 unknown, 1 no spoofing, 2 spoofing indicated, 3 spoofing affirmed"
    if "jamFlags" in r.dtype.names:
        jam, spoof, shift = r["jamFlags"], r["spfFlags"], 0
    else:
        jam, spoof, shift = r["sigSecFlags"], r["sigSecFlags"], 3
    out = [
        ("jam_det_enabled", _bit(jam, 0), "jamming detection is enabled"),
        ("jamming_state", _bits(jam, 1, 2), jamming),
        ("spf_det_enabled", _bit(spoof, shift), "spoofing detection is enabled"),
        ("spoofing_state", _bits(spoof, shift + 1, 3), spoofing),
    ]
    if "jamFlags" in r.dtype.names:
        return out
    m.rows, m.slot, b = _repeat(m, SEC_SIG_V2.itemsize, SEC_SIG_FREQ, r["jamNumCentFreqs"])
    freq = b["jamStateCentFreq"]
    return out + [("jam_num_cent_freqs", r["jamNumCentFreqs"], "center frequencies listed")] + _pivot(
        m, _bits(freq, 0, 24).astype(np.int64), lambda k: f"{k}_khz",
        [("jammed", _bit(freq, 24), np.float32, "signals on this center frequency are jammed")],
    )


def _sec_osnma(m):
    r, b = m.r, m.b
    origin = "0 factory default, 1 satellites, 2 aided message, 3 NVS"
    return _bit_fields(r["nmaHeader"], (
        (0, 1, "header_auth_status", "the NMA header is authenticated"),
        (1, 2, "nma_status", "0 not authenticated, 1 test, 2 operational, 3 do not use"),
        (3, 2, "chain_in_force", "id of the TESLA chain in force"),
        (5, 3, "cpks", "0 n/a, 1 nominal, 2 end of chain, 3 chain revoked, 4 new public key, 5 public key revoked, 6 new Merkle tree, 7 alert"),
    )) + _bit_fields(r["osnmaMonitoring"], (
        (0, 1, "osnma_enabled", "OSNMA is enabled"),
        (1, 5, "number_svs", "satellites OSNMA data is collected from"),
        (6, 2, "nma_header_update", "0 no update, 1 pending and healthy, 2 pending with a service problem"),
    )) + _bit_fields(r["timSyncReq"], (
        (0, 1, "tim_sync_enabled", "the time synchronization requirement is applied"),
        (1, 3, "tim_sync_status", "0 not performed, 1 no trusted time, 2 trusted time not accurate, 3 passed, 4 failed"),
    )) + [
        ("tim_sync_req_diff [ms]", r["timSyncReqDiff"], "difference from the time synchronization requirement"),
    ] + _bit_fields(r["dsmAuthentication"], (
        (0, 6, "dsm_authentication_status", "0 none, 1 KROOT ok, 2 PKR ok, 3 alert, 4 KROOT failed, 5 PKR failed, 6 unknown key, 7 decompression failed, 8 not supported, 9 no future Merkle root"),
        (6, 2, "hash_function", "hash function in use"),
        (8, 2, "mac_function", "MAC function in use"),
        (10, 4, "pub_key_id", "public key id in use"),
        (14, 8, "mac_lookup_table", "MAC lookup table index"),
        (22, 4, "key_size", "TESLA key size index"),
        (26, 4, "mac_size", "MAC size index"),
        (30, 1, "from_nvs", "the configuration comes from NVS"),
    )) + _bit_fields(r["teslaKey"], (
        (0, 3, "tesla_key_auth_status", "0 none, 1 authenticated, 2 failed, 3 ongoing, 4 key in the past"),
        (3, 12, "wn_sf", "Galileo week of the subframe carrying the key"),
        (15, 15, "tow_sf", "Galileo time of week of the subframe carrying the key, in 30 s"),
        (30, 2, "chain_id", "chain id of the authenticated key"),
    )) + _bit_fields(r["generalAndTiming"], (
        (0, 6, "auth_svs", "satellites whose orbit and clock data were checked"),
        (6, 6, "auth_num_tim", "timing parameter authentications"),
        (12, 2, "timing_auth_result", "0 none, 1 authenticated, 2 failed"),
        (14, 1, "mac_adkd_type", "0 fast MACs, 1 slow MACs"),
        (15, 2, "pub_key_src", origin),
        (17, 2, "merkle_root_src", origin),
        (19, 1, "merkle_root_val", "the Merkle tree root is valid"),
        (20, 2, "future_merkle_root_src", origin),
        (22, 1, "future_merkle_root_val", "the future Merkle tree root is valid"),
        (23, 1, "pub_key_val", "the public key is valid"),
        (24, 1, "future_pub_key_val", "the future public key is valid"),
        (25, 2, "future_pub_key_src", origin),
        (27, 4, "future_pub_key_id", "public key id after the next key update"),
    )) + _pivot(m, 2 << 16 | b["svId"].astype(np.int64) << 8, _sv_name, [
        ("iode", _bits(b["bitfield1"], 0, 10), np.float32, "issue of data of the checked ephemeris"),
        ("auth_num", _bits(b["bitfield1"], 10, 5), np.float32, "times the same data was authenticated"),
        ("auth_failed", _bit(b["bitfield1"], 15), np.float32, "navigation data authentication failed"),
    ])


def _sec_siglog(m):
    b = m.b
    return [
        ("num_events", m.r["numEvents"], "events listed"),
        ("time_elapsed [s]", _lanes(m, b["timeElapsed"], np.float64), "time since the event, 4294967295 for more than 45 days"),
        ("detection_type", _lanes(m, b["detectionType"]), "0 simulated signal, 1 abnormal signal, 2 INS/GNSS mismatch, 3 abrupt changes, 4 jamming, 5 authentication failed, 6 replayed signals"),
        ("event_type", _lanes(m, b["eventType"]), "0 started, 1 stopped, 2 triggered, 3 timed out"),
    ]


MESSAGES = {
    (0x01, 0x01): ("nav_posecef", NAV_POSECEF, None, _nav_posecef),
    (0x01, 0x02): ("nav_posllh", NAV_POSLLH, None, _nav_posllh),
    (0x01, 0x03): ("nav_status", NAV_STATUS, None, _nav_status),
    (0x01, 0x04): ("nav_dop", NAV_DOP, None, _nav_dop),
    (0x01, 0x05): ("nav_att", NAV_ATT, None, _nav_att),
    (0x01, 0x06): ("nav_sol", NAV_SOL, None, _nav_sol),
    (0x01, 0x07): ("nav_pvt", NAV_PVT, None, _nav_pvt),
    (0x01, 0x09): ("nav_odo", NAV_ODO, None, _nav_odo),
    (0x01, 0x11): ("nav_velecef", NAV_VELECEF, None, _nav_velecef),
    (0x01, 0x12): ("nav_velned", NAV_VELNED, None, _nav_velned),
    (0x01, 0x13): ("nav_hpposecef", NAV_HPPOSECEF, None, _nav_hpposecef),
    (0x01, 0x14): ("nav_hpposllh", NAV_HPPOSLLH, None, _nav_hpposllh),
    (0x01, 0x17): ("nav_pvat", NAV_PVAT, None, _nav_pvat),
    (0x01, 0x20): ("nav_timegps", NAV_TIMEGPS, None, _nav_timegps),
    (0x01, 0x21): ("nav_timeutc", NAV_TIMEUTC, None, _nav_timeutc),
    (0x01, 0x22): ("nav_clock", NAV_CLOCK, None, _nav_clock),
    (0x01, 0x23): ("nav_timeglo", NAV_TIMEGLO, None, _nav_timeglo),
    (0x01, 0x24): ("nav_timebds", NAV_TIMEGNSS, None, _nav_timegnss),
    (0x01, 0x25): ("nav_timegal", NAV_TIMEGNSS, None, _nav_timegnss),
    (0x01, 0x26): ("nav_timels", NAV_TIMELS, None, _nav_timels),
    (0x01, 0x27): ("nav_timeqzss", NAV_TIMEGNSS, None, _nav_timegnss),
    (0x01, 0x28): ("nav_nmi", NAV_NMI, None, _nav_nmi),
    (0x01, 0x30): ("nav_svinfo", NAV_SVINFO, (NAV_SVINFO_CH, "numCh"), _nav_svinfo),
    (0x01, 0x31): ("nav_dgps", NAV_DGPS, (NAV_DGPS_CH, "numCh"), _nav_dgps),
    (0x01, 0x32): ("nav_sbas", NAV_SBAS, (NAV_SBAS_SV, "cnt"), _nav_sbas),
    (0x01, 0x34): ("nav_orb", NAV_ORB, (NAV_ORB_SV, "numSv"), _nav_orb),
    (0x01, 0x35): ("nav_sat", NAV_SAT, (NAV_SAT_SV, "numSvs"), _nav_sat),
    (0x01, 0x36): ("nav_cov", NAV_COV, None, _nav_cov),
    (0x01, 0x39): ("nav_geofence", NAV_GEOFENCE, (NAV_GEOFENCE_FENCE, "numFences"), _nav_geofence),
    (0x01, 0x3B): ("nav_svin", NAV_SVIN, None, _nav_svin),
    (0x01, 0x3C): ("nav_relposned", (NAV_RELPOSNED_V1, NAV_RELPOSNED_V0), None, _nav_relposned),
    (0x01, 0x3D): ("nav_eell", NAV_EELL, None, _nav_eell),
    (0x01, 0x42): ("nav_slas", NAV_SLAS, (NAV_SLAS_SV, "cnt"), _nav_slas),
    (0x01, 0x43): ("nav_sig", NAV_SIG, (NAV_SIG_SIG, "numSigs"), _nav_sig),
    (0x01, 0x60): ("nav_aopstatus", NAV_AOPSTATUS, None, _nav_aopstatus),
    (0x01, 0x61): ("nav_eoe", NAV_EOE, None, _nav_eoe),
    (0x01, 0x62): ("nav_pl", NAV_PL, None, _nav_pl),
    (0x01, 0x63): ("nav_timenavic", NAV_TIMEGNSS, None, _nav_timegnss),
    (0x02, 0x13): ("rxm_sfrbx", RXM_SFRBX, None, _rxm_sfrbx),
    (0x02, 0x14): ("rxm_measx", RXM_MEASX, (RXM_MEASX_SV, "numSV"), _rxm_measx),
    (0x02, 0x15): ("rxm_rawx", RXM_RAWX, (RXM_RAWX_MEAS, "numMeas"), _rxm_rawx),
    (0x02, 0x20): ("rxm_svsi", RXM_SVSI, (RXM_SVSI_SV, "numSV"), _rxm_svsi),
    (0x02, 0x32): ("rxm_rtcm", RXM_RTCM, None, _rxm_rtcm),
    (0x02, 0x33): ("rxm_spartn", RXM_SPARTN, None, _rxm_spartn),
    (0x02, 0x34): ("rxm_cor", RXM_COR, None, _rxm_cor),
    (0x02, 0x59): ("rxm_rlm", RXM_RLM, None, _rxm_rlm),
    (0x02, 0x61): ("rxm_imes", RXM_IMES, (RXM_IMES_TX, "numTx"), _rxm_imes),
    (0x02, 0x72): ("rxm_pmp", {0: RXM_PMP_V0, 1: RXM_PMP_V1}, None, _rxm_pmp),
    (0x02, 0x73): ("rxm_qzssl6", RXM_QZSSL6, None, _rxm_qzssl6),
    (0x04, 0x00): ("inf_error", None, None, _inf),
    (0x04, 0x01): ("inf_warning", None, None, _inf),
    (0x04, 0x02): ("inf_notice", None, None, _inf),
    (0x04, 0x03): ("inf_test", None, None, _inf),
    (0x04, 0x04): ("inf_debug", None, None, _inf),
    (0x05, 0x00): ("ack_nak", ACK, None, _ack),
    (0x05, 0x01): ("ack_ack", ACK, None, _ack),
    (0x09, 0x14): ("upd_sos", UPD_SOS, None, _upd_sos),
    (0x0A, 0x02): ("mon_io", None, (MON_IO_PORT, None), _mon_io),
    (0x0A, 0x04): ("mon_ver", MON_VER, (MON_VER_EXT, None), _mon_ver),
    (0x0A, 0x06): ("mon_msgpp", MON_MSGPP, None, _mon_msgpp),
    (0x0A, 0x07): ("mon_rxbuf", MON_RXBUF, None, _mon_buf),
    (0x0A, 0x08): ("mon_txbuf", MON_TXBUF, None, _mon_buf),
    (0x0A, 0x09): ("mon_hw", MON_HW, None, _mon_hw),
    (0x0A, 0x0B): ("mon_hw2", MON_HW2, None, _mon_hw2),
    (0x0A, 0x21): ("mon_rxr", MON_RXR, None, _mon_rxr),
    (0x0A, 0x27): ("mon_patch", MON_PATCH, (MON_PATCH_ENTRY, "nEntries"), _mon_patch),
    (0x0A, 0x28): ("mon_gnss", MON_GNSS, None, _mon_gnss),
    (0x0A, 0x2E): ("mon_smgr", MON_SMGR, None, _mon_smgr),
    (0x0A, 0x2F): ("mon_spt", MON_SPT, (MON_SPT_SENSOR, "numSensor"), _mon_spt),
    (0x0A, 0x31): ("mon_span", MON_SPAN, (MON_SPAN_BLOCK, "numRfBlocks"), _mon_span),
    (0x0A, 0x32): ("mon_batch", MON_BATCH, None, _mon_batch),
    (0x0A, 0x36): ("mon_comms", MON_COMMS, (MON_COMMS_PORT, "nPorts"), _mon_comms),
    (0x0A, 0x37): ("mon_hw3", MON_HW3, (MON_HW3_PIN, "nPins"), _mon_hw3),
    (0x0A, 0x38): ("mon_rf", MON_RF, (MON_RF_BLOCK, "nBlocks"), _mon_rf),
    (0x0A, 0x39): ("mon_sys", MON_SYS, None, _mon_sys),
    (0x0B, 0x01): ("aid_ini", AID_INI, None, _aid_ini),
    (0x0B, 0x02): ("aid_hui", AID_HUI, None, _aid_hui),
    (0x0B, 0x30): ("aid_alm", AID_ALM, None, _aid_alm),
    (0x0B, 0x31): ("aid_eph", AID_EPH, None, _aid_eph),
    (0x0B, 0x33): ("aid_aop", AID_AOP, None, _aid_aop),
    (0x0D, 0x01): ("tim_tp", TIM_TP, None, _tim_tp),
    (0x0D, 0x03): ("tim_tm2", TIM_TM2, None, _tim_tm2),
    (0x0D, 0x04): ("tim_svin", TIM_SVIN, None, _tim_svin),
    (0x0D, 0x06): ("tim_vrfy", TIM_VRFY, None, _tim_vrfy),
    (0x0D, 0x11): ("tim_dosc", TIM_DOSC, None, _tim_dosc),
    (0x0D, 0x12): ("tim_tos", TIM_TOS, None, _tim_tos),
    (0x0D, 0x13): ("tim_smeas", TIM_SMEAS, (TIM_SMEAS_MEAS, "numMeas"), _tim_smeas),
    (0x0D, 0x15): ("tim_vcocal", {3: TIM_VCOCAL}, None, _tim_vcocal),
    (0x0D, 0x16): ("tim_fchg", TIM_FCHG, None, _tim_fchg),
    (0x10, 0x02): ("esf_meas", ESF_MEAS, None, _esf_meas),
    (0x10, 0x03): ("esf_raw", ESF_RAW, None, _esf_raw),
    (0x10, 0x10): ("esf_status", ESF_STATUS, (ESF_STATUS_SENS, "numSens"), _esf_status),
    (0x10, 0x14): ("esf_alg", ESF_ALG, None, _esf_alg),
    (0x10, 0x15): ("esf_ins", ESF_INS, None, _ins),
    (0x13, 0x21): ("mga_flash_ack", {3: MGA_FLASH_ACK}, None, _mga_flash_ack),
    (0x13, 0x60): ("mga_ack", MGA_ACK, None, _mga_ack),
    (0x21, 0x08): ("log_info", LOG_INFO, None, _log_info),
    (0x21, 0x0B): ("log_retrievepos", LOG_RETRIEVEPOS, None, _log_retrievepos),
    (0x21, 0x0D): ("log_retrievestring", LOG_RETRIEVESTRING, None, _log_retrievestring),
    (0x21, 0x0E): ("log_findtime", LOG_FINDTIME, None, _log_findtime),
    (0x21, 0x0F): ("log_retrieveposextra", LOG_RETRIEVEPOSEXTRA, None, _log_retrieveposextra),
    (0x21, 0x11): ("log_batch", LOG_BATCH, None, _log_batch),
    (0x27, 0x03): ("sec_uniqid", {1: SEC_UNIQID_V1, 2: SEC_UNIQID_V2}, None, _sec_uniqid),
    (0x27, 0x09): ("sec_sig", {1: SEC_SIG_V1, 2: SEC_SIG_V2}, None, _sec_sig),
    (0x27, 0x0A): ("sec_osnma", {2: SEC_OSNMA_V2}, (SEC_OSNMA_SV, None), _sec_osnma),
    (0x27, 0x10): ("sec_siglog", SEC_SIGLOG, (SEC_SIGLOG_EVENT, "numEvents"), _sec_siglog),
    (0x28, 0x00): ("hnr_pvt", HNR_PVT, None, _hnr_pvt),
    (0x28, 0x01): ("hnr_att", NAV_ATT, None, _nav_att),
    (0x28, 0x02): ("hnr_ins", ESF_INS, None, _ins),
}
NAV2_IDS = (
    0x01, 0x02, 0x03, 0x04, 0x07, 0x09, 0x11, 0x12, 0x17, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27,
    0x32, 0x35, 0x36, 0x3B, 0x3D, 0x42, 0x43, 0x61, 0x63,
)
for _id in NAV2_IDS:
    _name, *_spec = MESSAGES[0x01, _id]
    MESSAGES[0x29, _id] = (_name.replace("nav_", "nav2_"), *_spec)


def _message(u8, offsets, lengths, layout, repeat):
    keep = np.ones(offsets.size, bool)
    if isinstance(layout, dict):
        first = u8[offsets]
        version = max(layout, key=lambda v: np.count_nonzero(first == v))
        keep, layout = first == version, layout[version]
    elif isinstance(layout, tuple):
        layout = next((d for d in layout if d.itemsize <= lengths.max()), layout[-1])
    header = layout.itemsize if layout is not None else 0
    keep &= lengths >= header
    if not keep.any():
        return None
    offsets, lengths = offsets[keep], lengths[keep]
    m = SimpleNamespace(keep=keep, n=offsets.size, u8=u8, at=offsets, size=lengths)
    if layout is not None:
        m.r = _records(u8, offsets, layout)
    if repeat is not None:
        block, count_field = repeat
        m.rows, m.slot, m.b = _repeat(m, header, block, lengths if count_field is None else m.r[count_field])
    return m


def _unknown_topic(key):
    cls, msg_id = int(key) >> 8, int(key) & 0xFF
    if (cls, msg_id) in OPAQUE_NAME:
        return OPAQUE_NAME[cls, msg_id]
    if cls in CLASS_NAME:
        return f"{CLASS_NAME[cls]}_{msg_id:02x}"
    return f"ubx_{cls:02x}_{msg_id:02x}"


def _topic(topic, t, clock_tip, fields):
    clock = next(((v, tip) for name, v, tip in fields if name == "rtc"), (t, clock_tip))
    out = [(f"{topic}.rtc", np.maximum.accumulate(clock[0]), clock[1])]
    return out + [(f"{topic}.{name}", v, tip) for name, v, tip in fields if name != "rtc"]


def Parse(raw_data):
    u8 = np.ascontiguousarray(raw_data).view(np.uint8)
    keys, offsets, lengths = _scan(u8)
    if keys.size == 0:
        raise ValueError("no UBX frames found: expected 0xB5 0x62 sync bytes followed by a valid checksum")
    rel, tow, clock_tip = _timeline(u8, keys, offsets, lengths)
    leap = _leap_seconds(u8, keys, offsets, lengths)

    out = []
    for key in np.unique(keys):
        idx = np.flatnonzero(keys == key)
        spec = MESSAGES.get((int(key) >> 8, int(key) & 0xFF))
        rest = _unknown_topic(key)
        if spec is not None:
            topic, layout, repeat, decode = spec
            rest = f"{topic}_undecoded"
            m = _message(u8, offsets[idx], lengths[idx], layout, repeat)
            if m is not None:
                m.t, m.tow, m.leap = rel[idx][m.keep], tow[idx][m.keep], leap
                out += _topic(topic, m.t, clock_tip, decode(m))
                idx = idx[~m.keep]
        if idx.size:
            fields = [("length [B]", lengths[idx].astype(np.uint16), "payload length; this payload is not decoded")]
            out += _topic(rest, rel[idx], clock_tip, fields)
    return out
